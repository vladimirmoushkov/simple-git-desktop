//! Abort: `git cherry-pick --abort` and `git merge --abort` against the engine, on two copies that Git itself brought into
//! the same state. What is stopped halfway can be asked for again, and nothing is lost on the way. And the changes that a
//! merge has put aside (`--autostash`), after an abort and after a commit.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use common::every_step::{EveryStep, same_times, settle};
use sgd_core::native_write::{CommitRequest, set_failpoint};
use sgd_core::{Cancel, CherryPickResult};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use support::*;

const STATE: [&str; 12] = [
    "ORIG_HEAD",
    "MERGE_HEAD",
    "MERGE_MODE",
    "MERGE_MSG",
    "MERGE_RR",
    "MERGE_LABELS",
    "MERGE_AUTOSTASH",
    "AUTO_MERGE",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "SQUASH_MSG",
    "sgd-written",
];

/// [`snapshot`] with the state files, and with what each file is (`snapshot` reads through links and knows no modes).
fn whole(d: &Path) -> String {
    let mut out = snapshot(d);
    let git = std::path::PathBuf::from(git_ok(d, &["rev-parse", "--absolute-git-dir"]).trim());
    for name in STATE {
        if let Ok(text) = std::fs::read(git.join(name)) {
            out.push_str(&format!("[{name}] {}\n", String::from_utf8_lossy(&text)));
        }
    }
    out.push_str(&kinds(d));
    out
}

#[cfg(unix)]
fn kinds(d: &Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    let mut out = String::new();
    let mut entries: Vec<_> = std::fs::read_dir(d).unwrap().flatten().map(|entry| entry.path()).collect();
    entries.sort();
    for path in entries {
        let meta = path.symlink_metadata().unwrap();
        let link = std::fs::read_link(&path).ok();
        let name = path.file_name().unwrap().to_owned();
        out.push_str(&format!("{name:?} {:?} {link:?} {}\n", meta.file_type(), meta.permissions().mode() & 0o100));
    }
    out
}

#[cfg(not(unix))]
fn kinds(_: &Path) -> String {
    String::new()
}

/// A copy of the folder `from` in the place of `to`.
fn copy(from: &Path, to: &Path) {
    let _ = std::fs::remove_dir_all(to);
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let (kind, target) = (entry.file_type().unwrap(), to.join(entry.file_name()));
        match () {
            _ if kind.is_dir() => copy(&entry.path(), &target),
            #[cfg(unix)]
            _ if kind.is_symlink() => {
                std::os::unix::fs::symlink(std::fs::read_link(entry.path()).unwrap(), target).unwrap()
            }
            _ => drop(std::fs::copy(entry.path(), target).unwrap()),
        }
    }
}

fn assert_whole(what: &str, pair: &Pair) {
    let (git, native) = (whole(&pair.git), whole(&pair.native));
    assert!(git == native, "{what}: differs from Git's\n--- git\n{git}\n--- native\n{native}");
}

/// Runs `call` until the step `step`, where the process dies or the disk fails. Whether it got there.
fn stopped_at(step: &'static str, dies: bool, call: impl FnOnce() -> anyhow::Result<()>) -> bool {
    let hit = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = hit.clone();
    set_failpoint(Some(Box::new(move |name| {
        (name == step).then(|| {
            seen.set(true);
            dies
        })
    })));
    let outcome = catch_unwind(AssertUnwindSafe(call));
    set_failpoint(None);
    assert!(!matches!(outcome, Ok(Ok(()))), "{step}: it went on");
    hit.get()
}

#[cfg(unix)]
fn executable(path: &Path, on: bool) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(if on { 0o755 } else { 0o644 })).unwrap();
}

/// `main` and `side`, which edit `a.txt` in one place. `side` also changes a file, a mode, a link, a file into a link and
/// a link into a file, removes one and adds one in a folder of its own.
fn two_branches(d: &Path) {
    write(d, "a.txt", "1\n2\n3\n");
    write(d, "b.txt", "b\n");
    write(d, "gone.txt", "gone on side\n");
    write(d, "mode.sh", "echo\n");
    write(d, "keep.txt", "k\n");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("b.txt", d.join("link")).unwrap();
        std::os::unix::fs::symlink("b.txt", d.join("link-to-file")).unwrap();
        write(d, "file-to-link", "text\n");
    }
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
    git_ok(d, &["switch", "-q", "-c", "side"]);
    write(d, "a.txt", "1\nside\n3\n");
    write(d, "b.txt", "b of side\n");
    write(d, "new/n.txt", "n\n");
    std::fs::remove_file(d.join("gone.txt")).unwrap();
    #[cfg(unix)]
    {
        executable(&d.join("mode.sh"), true);
        for name in ["link", "link-to-file", "file-to-link"] {
            std::fs::remove_file(d.join(name)).unwrap();
        }
        std::os::unix::fs::symlink("a.txt", d.join("link")).unwrap();
        std::os::unix::fs::symlink("a.txt", d.join("file-to-link")).unwrap();
        write(d, "link-to-file", "now a file\n");
    }
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0 + 10, &["commit", "-q", "-m", "side"]);
    git_ok(d, &["switch", "-q", "main"]);
    write(d, "a.txt", "1\nmain\n3\n");
    git_dated_ok(d, T0 + 20, &["commit", "-q", "-am", "main"]);
}

/// Both copies stopped in a cherry-pick of `side`, begun by Git.
fn stopped_pick(sb: &Sandbox, more: impl Fn(&Path)) -> Pair {
    let pair = Pair::empty(sb);
    pair.both(|d| {
        two_branches(d);
        more(d);
        assert_eq!(git_dated_try(d, T0 + 30, &["cherry-pick", "side"]).code, 1);
    });
    assert_whole("the start", &pair);
    pair
}

fn abort_pick(d: &Path) -> anyhow::Result<()> {
    native_dated(T0 + 40).abort_cherry_pick(&location(d), None, &Cancel::new())
}

/// The steps of the move, in order; `n` below is every file it writes.
const STEPS: [&str; 5] =
    ["worktree:removals", "worktree:writes", "worktree:create:b.txt", "worktree:create:gone.txt", "worktree:index"];

#[test]
fn an_abort_of_a_pick_that_stopped_between_files_and_index_can_be_run_again() {
    let mut wrong = Vec::new();
    for step in STEPS {
        for dies in [true, false] {
            // (a file that cannot be made the first way is made another way)
            if step.starts_with("worktree:create") && !dies {
                continue;
            }
            let sb = Sandbox::new("abort_pick_again");
            let pair = stopped_pick(&sb, |_| {});
            if !stopped_at(step, dies, || abort_pick(&pair.native)) {
                assert!(!step.starts_with("worktree:create") || cfg!(windows), "{step} was not reached");
            }
            assert!(git_dir(&pair.native).join("CHERRY_PICK_HEAD").exists(), "{step}: still in progress");
            assert_eq!(git_dated_try(&pair.git, T0 + 40, &["cherry-pick", "--abort"]).code, 0);
            if let Err(error) = abort_pick(&pair.native) {
                wrong.push(format!("{step}, dies {dies}: {error:#}"));
                continue;
            }
            assert_whole(step, &pair);
        }
    }
    assert!(wrong.is_empty(), "{} refused again:\n{}", wrong.len(), wrong.join("\n"));
}

/// Skip goes back the same way, and so does the abort of several commits, which leaves the branch where it began.
#[test]
fn a_skip_and_an_abort_of_several_picks_can_be_run_again() {
    for skip in [true, false] {
        let sb = Sandbox::new("abort_pick_several");
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            two_branches(d);
            git_ok(d, &["switch", "-q", "-c", "clean", "side~1"]);
            write(d, "clean.txt", "picked first\n");
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, T0 + 25, &["commit", "-q", "-m", "clean"]);
            git_ok(d, &["switch", "-q", "main"]);
            assert_eq!(git_dated_try(d, T0 + 30, &["cherry-pick", "clean", "side"]).code, 1);
        });
        let back = |d: &Path| {
            if skip {
                native_dated(T0 + 40).skip_cherry_pick(&location(d), None, &Cancel::new()).map(|_| ())
            } else {
                abort_pick(d)
            }
        };
        assert!(stopped_at("worktree:index", true, || back(&pair.native)));
        let step = if skip { "--skip" } else { "--abort" };
        assert_eq!(git_dated_try(&pair.git, T0 + 40, &["cherry-pick", step]).code, 0);
        back(&pair.native).expect(step);
        assert_whole(step, &pair);
        assert_eq!(pair.native.join("clean.txt").exists(), skip);
    }
}

/// A continue makes the commit and takes the commits that are left. Stopped at any of its steps, by a kill or by a disk that
/// refuses, it is finished by the next one; or what comes next is what Git answers and does with the same folder.
#[test]
fn a_continue_of_a_pick_that_stopped_anywhere_can_be_finished() {
    let answer = |result: anyhow::Result<CherryPickResult>| match result {
        Ok(result) if result.completed() && result.notices.is_empty() => "done".to_string(),
        Ok(result) if result.completed() => format!("done, but {:?}", result.notices),
        Ok(result) => format!("stopped: {}", result.message),
        Err(error) => format!("{error:#}"),
    };
    let goes_on = |dir: &Path| {
        let folder = git_dir(dir);
        folder.join("CHERRY_PICK_HEAD").exists() || folder.join("sequencer").exists()
    };
    // (what is left in the list: nothing, a commit that goes on without a conflict)
    for more in [false, true] {
        let sb = Sandbox::new("continue_pick_again");
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            two_branches(d);
            git_ok(d, &["switch", "-q", "-c", "clean", "side~1"]);
            write(d, "clean.txt", "picked last\n");
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, T0 + 25, &["commit", "-q", "-m", "clean"]);
            git_ok(d, &["switch", "-q", "main"]);
            let picks: &[&str] = if more { &["cherry-pick", "side", "clean"] } else { &["cherry-pick", "side"] };
            assert_eq!(git_dated_try(d, T0 + 30, picks).code, 1);
            write(d, "a.txt", "1\nmain and side\n3\n");
            git_ok(d, &["add", "a.txt"]);
        });
        let (kept, by_git) = (sb.path("kept"), sb.path("by-git"));
        // (each file is read again for an index that is as new as the files: more steps, and in each run the same)
        settle(&pair.native, true);
        copy(&pair.native, &kept);
        same_times(&pair.native, &kept);
        assert_eq!(git_dated_try(&pair.git, T0 + 40, &["cherry-pick", "--continue"]).code, 0);
        let whole_pick = whole(&pair.git);
        let go_on = || {
            let git = native_dated(T0 + 40);
            answer(git.continue_cherry_pick(&location(&pair.native), None, &Cancel::new()))
        };
        assert_eq!(go_on(), "done");
        assert_whole("not stopped", &pair);
        let (mut wrong, mut as_git) = (Vec::new(), Vec::new());
        for dies in [true, false] {
            let mut every = EveryStep::default();
            for run in every.by_ref() {
                copy(&kept, &pair.native);
                same_times(&kept, &pair.native);
                let this = run.clone();
                set_failpoint(Some(Box::new(move |name| this.is_at(name).then_some(dies))));
                let outcome = catch_unwind(AssertUnwindSafe(go_on));
                set_failpoint(None);
                let Some(at) = run.reached() else { continue };
                let name = at.name.as_str();
                let first = outcome.unwrap_or_else(|_| "died".to_string());
                let mut story = vec![format!("{more}, {at:?}, dies {dies}: {first}")];
                let checked = git_ok(&pair.native, &["fsck", "--no-dangling", "--no-progress"]);
                for lock in ["index.lock", "HEAD.lock", "refs/heads/main.lock"] {
                    let _ = std::fs::remove_file(git_dir(&pair.native).join(lock));
                }
                copy(&pair.native, &by_git);
                let mut is_like_git = true;
                let mut last = first.clone();
                for _ in 0..3 {
                    if goes_on(&pair.native) != goes_on(&by_git) {
                        is_like_git = false;
                    }
                    if !goes_on(&pair.native) {
                        break;
                    }
                    // (a file that the kill cut off is in the way: the person removes it, as the refusal says)
                    if last.contains("clean.txt\nPlease move or remove them") {
                        [&pair.native, &by_git]
                            .iter()
                            .for_each(|dir| std::fs::remove_file(dir.join("clean.txt")).unwrap());
                    }
                    // (the commit was made and only its state is left: what is said then asks for a skip)
                    let step = if last.contains("is now empty") { "--skip" } else { "--continue" };
                    last = match step {
                        "--skip" => {
                            let git = native_dated(T0 + 40);
                            answer(git.skip_cherry_pick(&location(&pair.native), None, &Cancel::new()))
                        }
                        _ => go_on(),
                    };
                    let gits = git_dated_try(&by_git, T0 + 40, &["cherry-pick", step]);
                    let is_same = whole(&pair.native) == whole(&by_git) && (gits.code == 0) == (last == "done");
                    is_like_git &= is_same;
                    story.push(format!("{step}: {last} | Git: {} | the same: {is_same}", gits.text()));
                }
                let now = whole(&pair.native);
                // (a file that could not be made is named)
                let is_told = first.contains("done, but") && first.contains("clean.txt");
                if name == "close:MERGE_MSG" && !dies {
                    assert!(first.contains("its message could not be saved: commit with a message"), "{first}");
                }
                // (the prepared message could not be deleted: it is offered for the next commit)
                let stays = "[MERGE_MSG] clean\n\n";
                let is_whole =
                    now == whole_pick || name == "state-file:MERGE_MSG" && now.replace(stays, "") == whole_pick;
                let missing: Vec<&str> = whole_pick.lines().filter(|line| !now.contains(line)).collect();
                let more: Vec<&str> = now.lines().filter(|line| !whole_pick.contains(line)).collect();
                let story = format!("{}{checked}\n    -{missing:?} +{more:?}", story.join("\n    "));
                match () {
                    _ if !checked.is_empty() => wrong.push(story),
                    _ if is_whole || is_told => (),
                    _ if is_like_git && first != "done" => as_git.push(story),
                    _ => wrong.push(story),
                }
            }
            assert!(every.had.len() > 10, "{:?}", every.had);
        }
        println!("AS GIT, {}: {}", as_git.len(), as_git.join("\n"));
        assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
    }
}

/// What was changed between the two tries is somebody's work: the second one refuses, in Git's words, and keeps it.
#[test]
fn an_abort_run_again_keeps_what_was_changed_in_between() {
    type Change = fn(&Path);
    #[cfg_attr(not(unix), allow(unused_mut))] // (more are added on Unix)
    let mut changes: Vec<(&str, Change)> = vec![
        ("b.txt", |d| write(d, "b.txt", "my own\n")),
        // (its content is the target's, only longer)
        ("gone.txt", |d| write(d, "gone.txt", "gone on side\nmore\n")),
    ];
    #[cfg(unix)]
    changes.extend([
        ("mode.sh", (|d| write(d, "mode.sh", "mine\n")) as Change),
        ("link", |d| {
            std::fs::remove_file(d.join("link")).unwrap();
            std::os::unix::fs::symlink("keep.txt", d.join("link")).unwrap();
        }),
        // a file with the text of the link, and a link to a file with the text of the file, are not what the target has
        ("link", |d| {
            std::fs::remove_file(d.join("link")).unwrap();
            write(d, "link", "b.txt");
        }),
        ("file-to-link", |d| {
            std::fs::remove_file(d.join("file-to-link")).unwrap();
            write(d, "elsewhere", "text\n");
            std::os::unix::fs::symlink("elsewhere", d.join("file-to-link")).unwrap();
        }),
        ("b.txt", |d| executable(&d.join("b.txt"), true)),
    ]);
    for (at, (path, change)) in changes.into_iter().enumerate() {
        let sb = Sandbox::new("abort_pick_edited");
        let pair = stopped_pick(&sb, |_| {});
        assert!(stopped_at("worktree:index", true, || abort_pick(&pair.native)));
        change(&pair.native);
        let before = whole(&pair.native);
        let error = abort_pick(&pair.native).expect_err(path).to_string();
        assert!(error.contains(path), "{at} {path}: {error}");
        assert_eq!(whole(&pair.native), before, "{at} {path}: something changed");
    }
}

/// A refusal says what to do after Git's words, and doing it lets the abort through.
#[test]
fn a_refused_abort_says_what_to_do_and_that_works() {
    type Step = fn(&Path);
    let cases: [(&str, Step, &str, Step); 3] = [
        (
            "changed after it was staged",
            |d| write(d, "b.txt", "my own\n"),
            "b.txt was changed after it was merged or staged, and going back would lose that change. Copy what you want \
             to keep to another place, stage b.txt, and try again.",
            |d| drop(git_ok(d, &["add", "b.txt"])),
        ),
        (
            "untracked in the way",
            |d| write(d, "gone.txt", "mine\n"),
            "gone.txt is not tracked, and it is where a file comes back. Move or rename it, and try again.",
            |d| std::fs::rename(d.join("gone.txt"), d.join("mine.txt")).unwrap(),
        ),
        (
            "a folder in the way",
            |d| write(d, "gone.txt/notes", "mine\n"),
            "gone.txt is a folder where a file comes back, and it holds files that are not tracked. Move or rename it, \
             and try again.",
            |d| std::fs::rename(d.join("gone.txt"), d.join("mine")).unwrap(),
        ),
    ];
    for (what, before, advice, follow) in cases {
        let sb = Sandbox::new("abort_pick_advice");
        let pair = stopped_pick(&sb, |_| {});
        pair.both(before);
        let start = whole(&pair.native);
        let by_git = git_dated_try(&pair.git, T0 + 40, &["cherry-pick", "--abort"]);
        assert_eq!(by_git.code, 128, "{what}");
        let error = abort_pick(&pair.native).expect_err(what).to_string();
        assert_eq!(error, format!("{}\n{advice}", by_git.stderr.trim_end()), "{what}");
        assert_eq!(whole(&pair.native), start, "{what}");
        pair.both(follow);
        assert_eq!(git_dated_try(&pair.git, T0 + 50, &["cherry-pick", "--abort"]).code, 0, "{what}");
        native_dated(T0 + 50).abort_cherry_pick(&location(&pair.native), None, &Cancel::new()).expect(what);
        assert_whole(what, &pair);
    }
}

/// A submodule is never touched by Git's `reset --merge`: one whose checkout has moved, and one that the pick added and the
/// person checked out.
#[test]
fn an_abort_leaves_submodules_as_git_does() {
    allow_folders();
    let mut wrong = Vec::new();
    const CASES: [&str; 8] = [
        "moved",
        "moved and staged",
        "moved, staged and moved again",
        "conflict",
        "conflict, moved to theirs",
        "conflict, resolved to theirs",
        "added, not checked out",
        "added, checked out",
    ];
    for (verb, case) in ["cherry-pick", "merge"].into_iter().flat_map(|verb| CASES.map(|case| (verb, case))) {
        let sb = Sandbox::new("abort_pick_submodule");
        let far = sb.path("far");
        std::fs::create_dir_all(&far).unwrap();
        git_ok(&far, &["init", "-q", "--initial-branch=main"]);
        for (n, text) in ["one", "two"].into_iter().enumerate() {
            write(&far, "l.txt", text);
            git_ok(&far, &["add", "-A"]);
            git_dated_ok(&far, T0 + n as i64, &["commit", "-q", "-m", text]);
        }
        git_ok(&far, &["checkout", "-q", "-b", "fork", "main~1"]);
        write(&far, "l.txt", "three");
        git_dated_ok(&far, T0 + 5, &["commit", "-q", "-am", "three"]);
        git_ok(&far, &["checkout", "-q", "main"]);
        let far_text = far.to_str().unwrap().to_string();
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            let add = || {
                git_ok(d, &["submodule", "--quiet", "add", &far_text, "sub"]);
                git_dated_ok(d, T0 + 25, &["commit", "-q", "-m", "submodule"]);
            };
            two_branches(d);
            if case.starts_with("added") {
                git_ok(d, &["switch", "-q", "side"]);
                add();
                git_dated_ok(d, T0 + 26, &["reset", "-q", "--soft", "side~2"]);
                git_dated_ok(d, T0 + 26, &["commit", "-q", "-m", "side with a submodule"]);
                // (its folder stays when Git leaves the branch)
                git_ok(d, &["submodule", "--quiet", "deinit", "-f", "--all"]);
                git_ok(d, &["switch", "-q", "main"]);
            } else if case.starts_with("conflict") {
                git_ok(d, &["submodule", "--quiet", "add", &far_text, "sub"]);
                git_ok(&d.join("sub"), &["checkout", "-q", "main~1"]);
                git_ok(d, &["add", "-A"]);
                git_dated_ok(d, T0 + 25, &["commit", "-q", "-m", "submodule"]);
                for (branch, at) in [("theirs", "origin/fork"), ("main", "origin/main")] {
                    if branch == "theirs" {
                        git_ok(d, &["switch", "-q", "-c", "theirs"]);
                    } else {
                        git_ok(d, &["switch", "-q", "main"]);
                    }
                    git_ok(&d.join("sub"), &["checkout", "-q", at]);
                    write(d, "a.txt", branch);
                    git_ok(d, &["add", "-A"]);
                    git_dated_ok(d, T0 + 26, &["commit", "-q", "-m", branch]);
                }
                assert_eq!(git_dated_try(d, T0 + 30, &[verb, "theirs"]).code, 1);
                assert!(git_ok(d, &["ls-files", "-u"]).contains("sub"));
                if case != "conflict" {
                    git_ok(&d.join("sub"), &["checkout", "-q", "origin/fork"]);
                }
                if case.contains("resolved") {
                    git_ok(d, &["add", "sub"]);
                }
                return;
            } else {
                add();
            }
            assert_eq!(git_dated_try(d, T0 + 30, &[verb, "side"]).code, 1);
            match case {
                "added, checked out" => drop(git_ok(d, &["submodule", "--quiet", "update", "--init"])),
                "added, not checked out" => {}
                _ => {
                    git_ok(&d.join("sub"), &["checkout", "-q", "HEAD~1"]);
                    if case != "moved" {
                        git_ok(d, &["add", "sub"]);
                    }
                    if case.ends_with("again") {
                        git_ok(&d.join("sub"), &["checkout", "-q", "origin/fork"]);
                    }
                }
            }
        });
        let start = whole(&pair.native);
        let by_git = git_dated_try(&pair.git, T0 + 40, &[verb, "--abort"]);
        assert_eq!(by_git.code, 0, "{verb}, {case}: {}", by_git.text());
        let ours = match verb {
            "merge" => abort_merge(&pair.native, &count(&pair.native)).map(|_| ()),
            _ => abort_pick(&pair.native),
        };
        match ours {
            Err(error) => {
                wrong.push(format!("{verb}, {case}: {error:#}\n   changed: {}", whole(&pair.native) != start))
            }
            Ok(()) if whole(&pair.git) != whole(&pair.native) => {
                wrong.push(format!("{verb}, {case}: git\n{}\nnative\n{}", whole(&pair.git), whole(&pair.native)));
            }
            Ok(()) => {}
        }
    }
    assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong.join("\n"));
}

// ------------------------------------------------------------------------------------------------------ git merge --abort

/// Both copies in a merge of `side` that stopped at the conflict in `a.txt`, begun by Git. `before` runs on main, `options`
/// go to the merge.
fn stopped_merge(sb: &Sandbox, options: &[&str], before: impl Fn(&Path)) -> Pair {
    let pair = Pair::empty(sb);
    pair.both(|d| {
        two_branches(d);
        before(d);
        let mut args = vec!["merge", "-q"];
        args.extend(options);
        args.push("side");
        assert_eq!(git_dated_try(d, T0 + 30, &args).code, 1);
    });
    assert_whole("the start", &pair);
    pair
}

fn count(d: &Path) -> Vec<String> {
    native().count_lost_with_merge(&location(d)).expect("the count")
}

fn abort_merge(d: &Path, confirmed: &[String]) -> anyhow::Result<Vec<String>> {
    native_dated(T0 + 40).abort_merge(&location(d), confirmed, None, &Cancel::new())
}

fn abort_by_git(d: &Path) -> Out {
    git_dated_try(d, T0 + 40, &["merge", "--abort"])
}

/// Both abort, both succeed, and everything is the same. What the engine told the person.
fn both_abort(what: &str, pair: &Pair) -> Vec<String> {
    let start = whole(&pair.native);
    let lost = count(&pair.native);
    assert_eq!(whole(&pair.native), start, "{what}: the count changed something");
    let by_git = abort_by_git(&pair.git);
    assert_eq!(by_git.code, 0, "{what}: {}", by_git.text());
    let said = abort_merge(&pair.native, &lost).unwrap_or_else(|error| panic!("{what}: {error:#}"));
    assert_whole(what, pair);
    assert!(lock_files(&pair.native).is_empty(), "{what}");
    said
}

type Edit = fn(&Path);

/// `MERGE_LABELS` (Git 2.98.0 keeps the names a merge used for its sides there; 2.56.1 writes none) goes wherever
/// `MERGE_RR` goes: an abort, the commit of the merge, a switch. The file is put there by hand.
#[test]
fn the_labels_of_a_merge_go_with_its_other_files() {
    type Ending = fn(&Path);
    let endings: [(&str, Ending); 3] = [
        ("abort", |d| {
            let lost = count(d);
            abort_merge(d, &lost).expect("abort");
        }),
        ("commit", |d| {
            write(d, "a.txt", "resolved\n");
            git_ok(d, &["add", "a.txt"]);
            native_dated(T0 + 40).commit(&location(d), "merged", None, None, &Cancel::new()).expect("commit");
        }),
        ("switch", |d| {
            git_ok(d, &["reset", "-q", "--hard"]);
            write(&git_dir(d), "MERGE_LABELS", "HEAD\nside\n");
            git_ok(d, &["branch", "-q", "next"]);
            native_dated(T0 + 40).switch(&location(d), "next", None, &Cancel::new()).expect("switch");
        }),
    ];
    for (what, end) in endings {
        let sb = Sandbox::new("merge_labels");
        let pair = stopped_merge(&sb, &[], |_| {});
        let labels = git_dir(&pair.native).join("MERGE_LABELS");
        write(&git_dir(&pair.native), "MERGE_LABELS", "HEAD\nside\n");
        end(&pair.native);
        assert!(!labels.exists(), "{what}: MERGE_LABELS stayed");
    }
}

/// What a stop leaves in the Git folder is gone when it is over, whichever way out the person takes in the app: the same
/// files as when Git ends it, `MERGE_LABELS` included, which only Git 2.98.0 writes, and Git's notes of conflicts, where
/// `rerere` is on. With `SGD_GIT_NEWER=<a Git 2.98.0>`
/// that Git makes the stop and ends its half; without it the file is put beside a stop of the Git at hand, which leaves it
/// alone.
#[test]
fn a_stop_that_is_over_leaves_the_files_that_git_leaves() {
    type End = fn(&Path) -> anyhow::Result<()>;
    fn ours(d: &Path) -> (sgd_core::Git, sgd_core::RepositoryLocation) {
        (native_dated(T0 + 40), location(d))
    }
    fn newest_stash(d: &Path) -> sgd_core::StashEntry {
        native().stashes(&location(d)).unwrap().remove(0)
    }
    let abort: End = abort_pick;
    let skip: End = |d| ours(d).0.skip_cherry_pick(&location(d), None, &Cancel::new()).map(drop);
    let go_on: End = |d| ours(d).0.continue_cherry_pick(&location(d), None, &Cancel::new()).map(drop);
    let commit: End = |d| ours(d).0.commit(&location(d), "resolved", None, None, &Cancel::new());
    let push: End = |d| ours(d).0.stash(&location(d), None, false, &Cancel::new()).map(drop);
    let push_all: End = |d| ours(d).0.stash(&location(d), None, true, &Cancel::new()).map(drop);
    let switch: End = |d| ours(d).0.switch(&location(d), "aside", None, &Cancel::new());
    let create: End = |d| ours(d).0.create_branch(&location(d), "new");
    let again: End = |d| ours(d).0.apply_stash(&location(d), &newest_stash(d), false, &Cancel::new()).map(drop);
    let forget: End = |d| ours(d).0.drop_stash(&location(d), &newest_stash(d), &Cancel::new());
    let take: End =
        |d| ours(d).0.take_conflict_side(&location(d), "a.txt", sgd_core::ConflictSide::Ours, &Cancel::new());
    let by_git = |d: &Path, arguments: &[&str]| {
        let mut git = common::newer_command().unwrap_or_else(common::command);
        git.current_dir(d).env("GIT_EDITOR", "true").args(arguments).output().unwrap()
    };
    const COMMIT: &[&str] = &["commit", "-q", "-m", "resolved"];
    // what the person makes of the file in conflict before it ends
    const OPEN: Option<&str> = None;
    const RESOLVED: Option<&str> = Some("1\nresolved\n3\n");
    const AS_HEAD: Option<&str> = Some("1\nlater\n3\n");
    #[derive(Clone, Copy, PartialEq)]
    enum Then {
        Over,
        AsBefore,
        StopsAgain,
    }
    use Then::*;
    // what stops, the file, how Git goes on, how the app does, and what is true then
    type Case<'a> = (&'a [&'a str], Option<&'a str>, &'a [&'a str], End, Then);
    let cases: [Case; 25] = [
        (&["cherry-pick", "side"], OPEN, &["cherry-pick", "--abort"], abort, Over),
        (&["cherry-pick", "side"], RESOLVED, &["cherry-pick", "--abort"], abort, Over),
        (&["cherry-pick", "side"], OPEN, &["cherry-pick", "--skip"], skip, Over),
        (&["cherry-pick", "side"], RESOLVED, &["cherry-pick", "--continue"], go_on, Over),
        (&["cherry-pick", "side"], RESOLVED, COMMIT, commit, Over),
        (&["cherry-pick", "clean", "side"], OPEN, &["cherry-pick", "--abort"], abort, Over),
        (&["cherry-pick", "clean", "side"], OPEN, &["cherry-pick", "--skip"], skip, Over),
        (&["cherry-pick", "clean", "side"], RESOLVED, &["cherry-pick", "--continue"], go_on, Over),
        (&["cherry-pick", "side", "clean"], OPEN, &["cherry-pick", "--abort"], abort, Over),
        (&["cherry-pick", "side", "clean"], OPEN, &["cherry-pick", "--skip"], skip, Over),
        (&["cherry-pick", "side", "clean"], RESOLVED, &["cherry-pick", "--continue"], go_on, Over),
        (&["cherry-pick", "side", "clean"], RESOLVED, COMMIT, commit, Over),
        (&["merge", "side"], OPEN, &["merge", "--abort"], |d| abort_merge(d, &count(d)).map(drop), Over),
        (&["merge", "side"], RESOLVED, COMMIT, commit, Over),
        // (a revert the app neither makes nor ends: it refuses the commit)
        // (nothing shows a stash as in progress: every operation is a way out)
        (&["stash", "apply"], RESOLVED, COMMIT, commit, Over),
        (&["stash", "apply"], RESOLVED, &["stash", "-q"], push, Over),
        (&["stash", "apply"], RESOLVED, &["stash", "-q", "-u"], push_all, Over),
        (&["stash", "apply"], AS_HEAD, &["switch", "-q", "aside"], switch, Over),
        (&["stash", "apply"], RESOLVED, &["switch", "-q", "-c", "new"], create, Over),
        (&["stash", "pop"], RESOLVED, COMMIT, commit, Over),
        (&["stash", "pop"], RESOLVED, &["stash", "-q"], push, Over),
        // (these end nothing: the files stay, or there is a new stop)
        (&["stash", "apply"], OPEN, &["checkout", "-q", "--ours", "a.txt"], take, AsBefore),
        (&["stash", "apply"], OPEN, &["stash", "drop", "-q"], forget, AsBefore),
        (&["stash", "apply"], AS_HEAD, &["stash", "apply", "-q"], again, StopsAgain),
        (&["stash", "apply"], AS_HEAD, &["stash", "-q"], push, AsBefore),
    ];
    let left = |d: &Path| {
        // (Git's commit leaves its notes of conflicts there without a note)
        let is_there = |name: &str| match std::fs::metadata(git_dir(d).join(name)) {
            Ok(file) => name != "MERGE_RR" || file.len() > 0,
            Err(_) => false,
        };
        let names = STATE.iter().chain(&["sequencer"]).filter(|name| is_there(name));
        names.filter(|name| **name != "ORIG_HEAD").copied().collect::<Vec<_>>()
    };
    let is_newer = common::newer_command().is_some();
    let mut wrong = Vec::new();
    // (each case without `rerere` and with it)
    for (at, (stops, made_of_it, end, app, then)) in cases.into_iter().chain(cases).enumerate() {
        let rerere = at >= cases.len();
        let what = format!("{stops:?}, the file {made_of_it:?}, {end:?}, rerere {rerere}");
        let sb = Sandbox::new("over");
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            two_branches(d);
            git_ok(d, &["switch", "-q", "-c", "clean", "side~1"]);
            write(d, "clean.txt", "clean\n");
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, T0 + 25, &["commit", "-q", "-m", "clean"]);
            git_ok(d, &["switch", "-q", "main"]);
            write(d, "a.txt", "1\nstash\n3\n");
            git_dated_ok(d, T0 + 26, &["stash", "-q"]);
            write(d, "a.txt", "1\nlater\n3\n");
            git_dated_ok(d, T0 + 27, &["commit", "-q", "-am", "later"]);
            git_ok(d, &["branch", "-q", "aside"]);
            git_ok(d, &["config", "rerere.enabled", if rerere { "true" } else { "false" }]);
            assert!(!by_git(d, stops).status.success(), "{what}: it did not stop");
            assert_eq!(git_dir(d).join("MERGE_RR").exists(), rerere, "{what}: the premise");
            if !is_newer {
                write(&git_dir(d), "MERGE_LABELS", "base\nours\ntheirs\n");
            }
            assert!(git_dir(d).join("MERGE_LABELS").exists(), "{what}: the premise");
            if let Some(text) = made_of_it {
                write(d, "a.txt", text);
                git_ok(d, &["add", "a.txt"]);
            }
        });
        let before = left(&pair.native);
        let gits = by_git(&pair.git, end);
        let mut theirs = left(&pair.git);
        // (Git 2.56.1 does not know the file, and the engine writes none)
        theirs.retain(|name| *name != "MERGE_LABELS" || if is_newer { then != StopsAgain } else { then == AsBefore });
        // (the engine notes no conflict, and takes the note of the old one away)
        theirs.retain(|name| *name != "MERGE_RR" || then != StopsAgain);
        theirs.sort();
        let ended = app(&pair.native).map_err(|error| format!("{error:#}"));
        let mut ours = left(&pair.native);
        ours.sort();
        println!("EVIDENCE|{what}|{before:?}|Git {:?}, {theirs:?}|the app {ended:?}, {ours:?}", gits.status.code());
        if gits.status.success() == (then == StopsAgain) || ended.is_err() || theirs != ours {
            wrong.push(format!("{what}: Git {gits:?} leaves {theirs:?}, the app {ended:?} {ours:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Git notes a conflict in `MERGE_RR` where `rerere` is on, in each worktree apart. However the app ends a cherry-pick that Git
/// stopped, the note of that worktree goes (also when a lock of that name is there, which Git's abort and skip pass over
/// too), the one of another worktree stays, and nothing is recorded. The same conflict is one again for Git afterwards:
/// with the note left there, its next commit would take HEAD's text for the resolution, and use it.
#[test]
fn a_stop_with_notes_of_conflicts_leaves_none() {
    type End = fn(&Path) -> anyhow::Result<()>;
    let endings: [(&str, bool, End); 4] = [
        ("abort", false, abort_pick),
        ("skip", false, |d| native_dated(T0 + 40).skip_cherry_pick(&location(d), None, &Cancel::new()).map(drop)),
        ("continue", true, |d| {
            native_dated(T0 + 40).continue_cherry_pick(&location(d), None, &Cancel::new()).map(drop)
        }),
        ("commit", true, |d| native_dated(T0 + 40).commit(&location(d), "resolved", None, None, &Cancel::new())),
    ];
    let own = |d: &Path| std::path::PathBuf::from(git_ok(d, &["rev-parse", "--absolute-git-dir"]).trim());
    for (what, resolved, end) in endings {
        for (in_linked, held) in [(false, false), (false, true), (true, false), (true, true)] {
            let case = format!("{what}, in the linked worktree {in_linked}, MERGE_RR.lock {held}");
            let sb = Sandbox::new("notes_of_conflicts");
            let (main, linked) = (Pair::empty(&sb).native, sb.path("linked"));
            two_branches(&main);
            write(&main, "a.txt", "1\nlater\n3\n");
            git_dated_ok(&main, T0 + 27, &["commit", "-q", "-am", "later"]);
            git_ok(&main, &["config", "rerere.enabled", "true"]);
            git_ok(&main, &["worktree", "add", "-q", "-b", "linked", linked.to_str().unwrap()]);
            for d in [&main, &linked] {
                assert!(!git_dated_try(d, T0 + 30, &["cherry-pick", "side"]).ok(), "{case}: it did not stop");
            }
            let (ended, other) = if in_linked { (&linked, &main) } else { (&main, &linked) };
            let note = |d: &Path| std::fs::read(own(d).join("MERGE_RR")).ok();
            let (notes, lock) = (note(other), own(ended).join("MERGE_RR.lock"));
            assert!(note(ended).is_some() && notes.is_some(), "{case}: the premise");
            let recorded = || {
                let conflicts = std::fs::read_dir(own(&main).join("rr-cache")).unwrap().flatten();
                let files = conflicts.flat_map(|one| std::fs::read_dir(one.path()).unwrap().flatten());
                let mut files: Vec<_> = files.map(|file| (file.path(), std::fs::read(file.path()).unwrap())).collect();
                files.sort();
                files
            };
            let before = recorded();
            if resolved {
                write(ended, "a.txt", "1\nresolved\n3\n");
                git_ok(ended, &["add", "a.txt"]);
            }
            if held {
                std::fs::write(&lock, "").unwrap();
            }
            end(ended).unwrap_or_else(|error| panic!("{case}: {error:#}"));
            assert_eq!(note(ended), None, "{case}");
            assert_eq!(note(other), notes, "{case}: the other worktree");
            assert_eq!(recorded(), before, "{case}: rr-cache");
            assert!(!own(ended).join("CHERRY_PICK_HEAD").exists(), "{case}");
            assert_eq!(git_ok(ended, &["status", "--porcelain"]), "", "{case}");
            if held {
                std::fs::remove_file(&lock).unwrap_or_else(|error| panic!("{case}: the lock is not ours: {error}"));
            }

            write(ended, "another.txt", "of Git\n");
            git_ok(ended, &["add", "another.txt"]);
            git_dated_ok(ended, T0 + 50, &["commit", "-q", "-m", "another file"]);
            if resolved {
                git_ok(ended, &["reset", "-q", "--hard", "HEAD~2"]);
            }
            assert!(!git_dated_try(ended, T0 + 60, &["cherry-pick", "side"]).ok(), "{case}: the same pick again");
            assert!(read(ended, "a.txt").contains("<<<<<<<"), "{case}: {}", read(ended, "a.txt"));
        }
    }
}

/// The names of an earlier stop, as Git 2.98.0 leaves them, never stand beside a stop that the engine writes down: not at any
/// step on the way, so not after a kill either. As with Git 2.98.0 a cherry-pick or a stash without a conflict leaves them,
/// and so does a merge that is refused. With `SGD_GIT_NEWER=<a Git 2.98.0>` that Git then makes the conflict again.
#[test]
fn an_older_labels_file_is_gone_before_a_stop_is_written_down() {
    type Act = fn(&Path) -> anyhow::Result<()>;
    fn merge(d: &Path, branch: &str) -> anyhow::Result<()> {
        let (git, cancel) = (native_dated(T0 + 30), Cancel::new());
        sgd_core::native_write::merge_branch(&git, &location(d), "main", &head_id(d), branch, None, &cancel)
    }
    fn pick(d: &Path, branch: &str) -> anyhow::Result<()> {
        let commit = git_ok(d, &["rev-parse", branch]).trim().to_string();
        let options = sgd_core::CherryPickOptions { record_origin: false, ..Default::default() };
        native_dated(T0 + 30).cherry_pick(&location(d), &[commit], &options, None, &Cancel::new()).map(drop)
    }
    fn apply(d: &Path) -> anyhow::Result<()> {
        let (git, at) = (native_dated(T0 + 30), location(d));
        let stash = git.stashes(&at)?.remove(0);
        git.apply_stash(&at, &stash, false, &Cancel::new()).map(drop)
    }
    let refusing_hook = |d: &Path| {
        let folder = git_dir(d).join("hooks");
        std::fs::create_dir_all(&folder).unwrap();
        common::write_hook(folder.join("pre-merge-commit"), "#!/bin/sh\nexit 1\n").unwrap();
    };
    let stashed = |d: &Path, path: &str| {
        write(d, path, "1\nstash\n3\n");
        git_dated_ok(d, T0 + 20, &["stash", "-q"]);
        write(d, "a.txt", "1\nother\n3\n");
        git_dated_ok(d, T0 + 21, &["commit", "-q", "-am", "other"]);
    };
    let nothing = |_: &Path| {};
    // what is done before, the operation, the file that shows it, and whether the old names go
    type Case<'a> = (&'a str, &'a dyn Fn(&Path), Act, &'a str, bool);
    let cases: [Case<'_>; 8] = [
        ("a merge", &nothing, |d| merge(d, "side"), "MERGE_HEAD", true),
        ("a merge that its hook refuses", &refusing_hook, |d| merge(d, "apart"), "MERGE_HEAD", true),
        (
            "a merge put back after a kill",
            &|d| {
                assert!(stopped_at("merge:index-saved", true, || merge(d, "side")), "not reached");
                assert!(!git_dir(d).join("MERGE_HEAD").exists());
            },
            |d| {
                let (git, at) = (native_dated(T0 + 30), location(d));
                let seen = git.interrupted_merge(&at)?.expect("an interrupted merge");
                git.finish_interrupted_merge(&at, &seen)
            },
            "MERGE_HEAD",
            true,
        ),
        ("a cherry-pick", &nothing, |d| pick(d, "side"), "CHERRY_PICK_HEAD", true),
        ("a stash", &|d| stashed(d, "a.txt"), apply, "AUTO_MERGE", true),
        ("a cherry-pick without a conflict", &nothing, |d| pick(d, "apart"), "HEAD", false),
        ("a stash without a conflict", &|d| stashed(d, "keep.txt"), apply, "AUTO_MERGE", false),
        ("a merge that is refused", &|d| write(d, "a.txt", "mine\n"), |d| merge(d, "side"), "ORIG_HEAD", false),
    ];
    const OLD: &str = "old-ours\nold-theirs\nold-base\n";
    let mut wrong = Vec::new();
    for (what, prepare, act, shown, go) in cases {
        let sb = Sandbox::new("older_labels");
        let pair = Pair::empty(&sb);
        let d = pair.native.clone();
        two_branches(&d);
        git_ok(&d, &["switch", "-q", "-c", "apart", "main~1"]);
        write(&d, "apart.txt", "apart\n");
        git_ok(&d, &["add", "apart.txt"]);
        git_dated_ok(&d, T0 + 15, &["commit", "-q", "-m", "apart"]);
        git_ok(&d, &["switch", "-q", "main"]);
        prepare(&d);
        let git = git_dir(&d);
        for name in ["AUTO_MERGE", "MERGE_HEAD", "CHERRY_PICK_HEAD"] {
            let _ = std::fs::remove_file(git.join(name));
        }
        write(&git, "MERGE_LABELS", OLD);
        let beside = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (found, at) = (beside.clone(), git.clone());
        set_failpoint(Some(Box::new(move |step| {
            let is_stopped = ["AUTO_MERGE", "MERGE_HEAD", "CHERRY_PICK_HEAD"].iter().any(|name| at.join(name).exists());
            if go && is_stopped && at.join("MERGE_LABELS").exists() {
                found.borrow_mut().push(step.to_string());
            }
            None
        })));
        let outcome = act(&d);
        set_failpoint(None);
        assert!(git.join(shown).exists(), "{what}: {outcome:?}");
        let kept = std::fs::read_to_string(git.join("MERGE_LABELS")).ok();
        if kept.as_deref() != (!go).then_some(OLD) || !beside.borrow().is_empty() {
            wrong.push(format!("{what}: {kept:?} is left; beside a stop at {:?}", beside.borrow()));
            continue;
        }
        let conflict = !git_ok(&d, &["ls-files", "-u"]).is_empty();
        if let Some(mut newer) = common::newer_command().filter(|_| go && conflict) {
            let made = newer.current_dir(&d).args(["checkout", "-q", "-m", "--", "a.txt"]).output().unwrap();
            assert!(made.status.success(), "{what}: {made:?}");
            let text = read(&d, "a.txt");
            assert!(text.contains("<<<<<<<") && !text.contains("old-"), "{what}: {text}");
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn an_aborted_merge_is_gits() {
    let nothing: Edit = |_| {};
    let cases: Vec<(&str, &[&str], Edit, Edit)> = vec![
        ("untouched", &[], nothing, nothing),
        ("resolved", &[], nothing, |d| {
            write(d, "a.txt", "mine\n");
            git_ok(d, &["add", "a.txt"]);
        }),
        ("half resolved", &[], nothing, |d| write(d, "a.txt", "half\n")),
        ("resolved by deleting", &[], nothing, |d| drop(git_ok(d, &["rm", "-q", "a.txt"]))),
        ("changed before", &[], |d| write(d, "keep.txt", "before\n"), nothing),
        ("changed after", &[], nothing, |d| write(d, "keep.txt", "after\n")),
        ("staged after", &[], nothing, |d| {
            write(d, "keep.txt", "after\n");
            write(d, "mine.txt", "new\n");
            git_ok(d, &["add", "-A"]);
        }),
        ("another file in a new folder", &[], nothing, |d| write(d, "new/keep", "k\n")),
        ("a merged file deleted", &[], nothing, |d| std::fs::remove_file(d.join("b.txt")).unwrap()),
        ("a pick's file is there too", &[], nothing, |d| {
            let id = git_ok(d, &["rev-parse", "side"]);
            write(&git_dir(d), "CHERRY_PICK_HEAD", &id);
        }),
        ("diff3", &[], |d| drop(git_ok(d, &["config", "merge.conflictStyle", "diff3"])), nothing),
        ("rerere", &[], |d| drop(git_ok(d, &["config", "rerere.enabled", "true"])), nothing),
        ("merge.autostash", &[], |d| drop(git_ok(d, &["config", "merge.autostash", "true"])), nothing),
        ("detached", &[], |d| drop(git_ok(d, &["switch", "-q", "--detach"])), nothing),
        ("no-ff", &["--no-ff"], nothing, nothing),
    ];
    for (what, options, before, after) in cases {
        let sb = Sandbox::new("abort_merge");
        let pair = stopped_merge(&sb, options, before);
        pair.both(after);
        let said = both_abort(what, &pair);
        assert!(said.is_empty(), "{what}: {said:?}");
        assert!(!git_dir(&pair.native).join("MERGE_HEAD").exists());
    }
}

#[test]
fn an_aborted_merge_without_a_conflict_is_gits() {
    let sb = Sandbox::new("abort_merge_clean");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        two_branches(d);
        git_dated_ok(d, T0 + 25, &["reset", "-q", "--hard", "main~1"]);
        git_dated_ok(d, T0 + 30, &["merge", "-q", "--no-ff", "--no-commit", "side"]);
    });
    assert_eq!(count(&pair.native), Vec::<String>::new());
    both_abort("not committed", &pair);
}

/// Two renames of one file, and a file on one side where the other has a folder: `x~HEAD` and both new names go.
#[test]
fn an_aborted_merge_takes_the_extra_names_away() {
    let sb = Sandbox::new("abort_merge_names");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        write(d, "x", "1\n2\n3\n4\n5\n6\n");
        write(d, "r", "a\nb\nc\nd\ne\nf\n");
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        git_ok(d, &["rm", "-q", "x"]);
        write(d, "x/f", "f\n");
        git_ok(d, &["mv", "r", "r-side"]);
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 10, &["commit", "-q", "-m", "side"]);
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "x", "1\n2\n3\n4\n5\n6\n7\n");
        git_ok(d, &["mv", "r", "r-main"]);
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 20, &["commit", "-q", "-m", "main"]);
        assert_eq!(git_dated_try(d, T0 + 30, &["merge", "-q", "side"]).code, 1);
        assert!(d.join("x~HEAD").exists());
    });
    assert_eq!(count(&pair.native), Vec::<String>::new());
    both_abort("names", &pair);
}

#[test]
fn an_aborted_merge_in_a_linked_worktree_is_gits() {
    let sb = Sandbox::new("abort_merge_linked");
    let pair = Pair::empty(&sb);
    // (of one name, which Git gives to the folder below .git/worktrees too)
    let linked = Pair { git: sb.path("1").join("linked"), native: sb.path("2").join("linked") };
    for (main, at) in [(&pair.git, &linked.git), (&pair.native, &linked.native)] {
        two_branches(main);
        git_ok(main, &["worktree", "add", "-q", "-b", "wt", at.to_str().unwrap(), "main"]);
        assert_eq!(git_dated_try(at, T0 + 30, &["merge", "-q", "side"]).code, 1);
    }
    both_abort("linked", &linked);
    assert_whole("the main worktree", &pair);
}

#[test]
fn an_aborted_pull_keeps_what_was_fetched() {
    let sb = Sandbox::new("abort_merge_pull");
    let far = sb.path("far");
    std::fs::create_dir_all(&far).unwrap();
    git_ok(&far, &["init", "-q", "--initial-branch=main"]);
    two_branches(&far);
    let pair = stopped_merge(&sb, &[], |_| {});
    pair.both(|d| {
        git_ok(d, &["merge", "--abort"]);
        assert_eq!(git_dated_try(d, T0 + 35, &["pull", "-q", "--no-rebase", far.to_str().unwrap(), "side"]).code, 1);
    });
    let fetched = read(&git_dir(&pair.native), "FETCH_HEAD");
    both_abort("pulled", &pair);
    assert_eq!(read(&git_dir(&pair.native), "FETCH_HEAD"), fetched);
}

/// Line ends are converted: an untouched conflict is no loss, and the files come back with the checkout's line ends.
#[test]
fn an_aborted_merge_with_converted_line_ends_is_gits() {
    let sb = Sandbox::new("abort_merge_crlf");
    let pair = stopped_merge(&sb, &[], |d| {
        git_ok(d, &["config", "core.autocrlf", "true"]);
        std::fs::remove_file(d.join("a.txt")).unwrap();
        git_ok(d, &["checkout", "-q", "--", "a.txt"]);
    });
    assert!(read(&pair.native, "a.txt").contains("\r\n"));
    assert_eq!(count(&pair.native), Vec::<String>::new());
    both_abort("crlf", &pair);
}

#[test]
fn without_a_merge_in_progress_the_abort_says_gits_words() {
    for squash in [false, true] {
        let sb = Sandbox::new("abort_merge_none");
        let pair = stopped_merge(&sb, &[], |_| {});
        pair.both(|d| {
            git_ok(d, &["merge", "--abort"]);
            if squash {
                git_dated_try(d, T0 + 30, &["merge", "-q", "--squash", "side"]);
            }
        });
        let by_git = abort_by_git(&pair.git);
        assert_eq!(by_git.code, 128);
        assert_eq!(abort_merge(&pair.native, &[]).unwrap_err().to_string(), by_git.stderr.trim_end());
        let error = native().count_lost_with_merge(&location(&pair.native)).unwrap_err();
        assert_eq!(error.to_string(), by_git.stderr.trim_end());
        assert_whole("none", &pair);
    }
}

/// Git refuses, and so does the engine, in the same words with a sentence of advice after them.
#[test]
fn a_refused_abort_of_a_merge_changes_nothing() {
    let cases: [(&str, Edit); 5] = [
        ("merged, then edited", |d| write(d, "b.txt", "mine\n")),
        ("staged, then edited", |d| {
            write(d, "keep.txt", "one\n");
            git_ok(d, &["add", "keep.txt"]);
            write(d, "keep.txt", "two\n");
        }),
        ("intent to add", |d| {
            write(d, "mine.txt", "mine\n");
            git_ok(d, &["add", "-N", "mine.txt"]);
        }),
        ("untracked in the way", |d| write(d, "gone.txt", "mine\n")),
        ("a folder in the way", |d| {
            std::fs::remove_file(d.join("a.txt")).unwrap();
            write(d, "a.txt/note", "mine\n");
        }),
    ];
    for (what, after) in cases {
        let sb = Sandbox::new("abort_merge_refused");
        // with an autostash: it must not be lost sight of, as it is with Git
        let pair = stopped_merge(&sb, &["--autostash"], |d| write(d, "keep.txt", "before\n"));
        pair.both(after);
        let start = whole(&pair.native);
        assert!(start.contains("[MERGE_AUTOSTASH]"));
        let lost = count(&pair.native);
        let by_git = abort_by_git(&pair.git);
        assert_eq!(by_git.code, 128, "{what}: {}", by_git.text());
        let error = abort_merge(&pair.native, &lost).expect_err(what).to_string();
        assert!(error.starts_with(&format!("{}\n", by_git.stderr.trim_end())), "{what}: {error}\n{}", by_git.text());
        assert!(error.ends_with("and try again."), "{what}: {error}");
        assert_eq!(whole(&pair.native), start, "{what}");
    }
}

/// A stated difference: where a folder of HEAD comes back and the person has a file of that name, Git deletes the file.
#[test]
fn an_untracked_file_in_the_place_of_a_folder_that_comes_back_is_refused_by_name() {
    let sb = Sandbox::new("abort_merge_file_for_a_folder");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        two_branches(d);
        let commit = |at: i64, message: &str| {
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, T0 + at, &["commit", "-q", "-m", message]);
        };
        write(d, "folder/x.txt", "one\n");
        commit(21, "a folder");
        git_ok(d, &["switch", "-q", "-c", "without"]);
        git_ok(d, &["rm", "-q", "-r", "folder"]);
        commit(22, "no folder");
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "folder/x.txt", "two\n");
        commit(23, "changed in the folder");
        assert_eq!(git_dated_try(d, T0 + 30, &["merge", "-q", "without"]).code, 1);
        std::fs::remove_dir_all(d.join("folder")).unwrap();
        write(d, "folder", "mine\n");
    });
    let start = whole(&pair.native);
    let lost = count(&pair.native);

    let by_git = abort_by_git(&pair.git);
    assert_eq!(by_git.code, 0, "Git refuses it now, and ours need not differ: {}", by_git.text());
    assert_eq!(read(&pair.git, "folder/x.txt"), "two\n");
    let mine = git_ok(&pair.native, &["hash-object", "folder"]);
    assert_ne!(git_try(&pair.git, &["cat-file", "-e", mine.trim()]).code, 0, "the text is in Git's repository");

    let error = format!("{:#}", abort_merge(&pair.native, &lost).expect_err("the person's file is in the way"));
    assert!(error.contains("folder is not tracked, and it is where a file comes back."), "{error}");
    assert_eq!(whole(&pair.native), start);
    std::fs::rename(pair.native.join("folder"), pair.native.join("mine.txt")).unwrap();
    abort_merge(&pair.native, &lost).expect("with the file moved away, as the refusal says");
    assert_eq!((read(&pair.native, "folder/x.txt"), read(&pair.native, "mine.txt")), ("two\n".into(), "mine\n".into()));
}

#[cfg(unix)]
fn no_text(d: &Path) -> std::path::PathBuf {
    d.join(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"n\xff.txt"))
}

#[cfg(unix)]
fn write_no_text(d: &Path, text: &str) {
    std::fs::write(no_text(d), text).unwrap();
}

/// macOS disks refuse a name that is not UTF-8 (error 92), so `what` cannot be made there.
#[cfg(unix)]
fn holds_names_that_are_no_text(what: &str) -> bool {
    let probe = Sandbox::new("abort_name_probe");
    match std::fs::write(no_text(&probe.root), "") {
        Err(error) if cfg!(target_os = "macos") && error.raw_os_error() == Some(92) => {
            eprintln!("not run: \"{what}\", this disk does not hold such a name");
            false
        }
        made => {
            made.unwrap();
            true
        }
    }
}

/// Stated differences: Git overwrites an ignored file, and here everything that cannot be done is refused by name first.
#[test]
fn what_is_not_done_is_refused_by_name_with_nothing_changed() {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut cases: Vec<(&str, &str, Edit)> = vec![
        ("an ignored file in the way", "gone.txt", |d| {
            write(d, "gone.txt", "mine\n");
            write(&git_dir(d), "info/exclude", "gone.txt\n");
        }),
        ("an autostash that is none", "MERGE_AUTOSTASH", |d| write(&git_dir(d), "MERGE_AUTOSTASH", "nothing\n")),
        ("an autostash that is no stash", "MERGE_AUTOSTASH", |d| {
            let id = git_ok(d, &["rev-parse", "side"]);
            write(&git_dir(d), "MERGE_AUTOSTASH", &id);
        }),
        ("a held index.lock", "index.lock", |d| write(&git_dir(d), "index.lock", "")),
        ("a held HEAD.lock", "HEAD.lock", |d| write(&git_dir(d), "HEAD.lock", "")),
    ];
    #[cfg(unix)]
    if holds_names_that_are_no_text("a name that is no text") {
        cases.push(("a name that is no text", "UTF-8", |d| {
            write_no_text(d, "mine\n");
            git_ok(d, &["add", "-A"]);
        }));
    }
    for (what, named, after) in cases {
        let sb = Sandbox::new("abort_merge_by_name");
        let pair = stopped_merge(&sb, &[], |_| {});
        let lost = count(&pair.native);
        after(&pair.native);
        let files = (worktree_files(&pair.native), index_bytes(&pair.native), git_files(&pair.native));
        let error = format!("{:#}", abort_merge(&pair.native, &lost).expect_err(what));
        assert!(error.contains(named), "{what}: {error}");
        let now = (worktree_files(&pair.native), index_bytes(&pair.native), git_files(&pair.native));
        assert_eq!(now, files, "{what}");
        assert!(git_dir(&pair.native).join("MERGE_HEAD").exists(), "{what}");
    }
}

/// An operation in progress: how it is begun by Git, its end by the engine with the words of a refusal, and by Git.
#[cfg(unix)]
struct WayBack {
    begun: &'static [&'static str],
    /// Asks what is lost, as the app does before it.
    asks: fn(&Path) -> anyhow::Result<()>,
    /// What the person asked for: before it, and where only that is asked what is lost.
    named: [&'static str; 2],
    again: [&'static str; 2],
    ends: fn(&Path) -> anyhow::Result<()>,
    by_git: &'static [&'static str],
}

#[cfg(unix)]
const WAYS_BACK: [WayBack; 4] = {
    const ASKS_PICK: fn(&Path) -> anyhow::Result<()> = |d| {
        let git = native();
        let seen = git.read_cherry_pick_for_show(&location(d))?.expect("a cherry-pick");
        git.lost_with_pick(&location(d), &seen).map(drop)
    };
    const SKIPS: fn(&Path) -> anyhow::Result<()> =
        |d| native_dated(T0 + 40).skip_cherry_pick(&location(d), None, &Cancel::new()).map(drop);
    const EITHER: &str = "abort or skip the cherry-pick";
    [
        WayBack {
            begun: &["merge", "-q", "side"],
            asks: |d| native().count_lost_with_merge(&location(d)).map(drop),
            named: ["abort the merge"; 2],
            again: ["abort again"; 2],
            ends: |d| abort_merge(d, &[]).map(drop),
            by_git: &["merge", "--abort"],
        },
        WayBack {
            begun: &["cherry-pick", "side"],
            asks: ASKS_PICK,
            named: [EITHER, "abort the cherry-pick"],
            again: ["try again", "abort again"],
            ends: abort_pick,
            by_git: &["cherry-pick", "--abort"],
        },
        WayBack {
            begun: &["cherry-pick", "side"],
            asks: ASKS_PICK,
            named: [EITHER, "skip this commit"],
            again: ["try again", "skip it again"],
            ends: SKIPS,
            by_git: &["cherry-pick", "--skip"],
        },
        // (back to before the first of them)
        WayBack {
            begun: &["cherry-pick", "clean", "side"],
            asks: ASKS_PICK,
            named: [EITHER, "abort the cherry-pick"],
            again: ["try again", "abort again"],
            ends: abort_pick,
            by_git: &["cherry-pick", "--abort"],
        },
    ]
};

/// Both copies where `way` began and stopped at `a.txt`. `on_main`, `on_side`: what the branches have at the name that is no text.
#[cfg(unix)]
fn stopped_beside_no_text(sb: &Sandbox, way: &WayBack, on_main: Option<&str>, on_side: Option<&str>) -> Pair {
    let pair = Pair::empty(sb);
    pair.both(|d| {
        let add = |text: Option<&str>, at: i64, message: &str| {
            let Some(text) = text else { return };
            write_no_text(d, text);
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, at, &["commit", "-q", "--amend", "-m", message]);
        };
        two_branches(d);
        add(on_main, T0 + 21, "main");
        git_ok(d, &["switch", "-q", "side"]);
        add(on_side, T0 + 22, "side");
        git_ok(d, &["switch", "-q", "-c", "clean", "side~1"]);
        write(d, "clean.txt", "picked first\n");
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 25, &["commit", "-q", "-m", "clean"]);
        git_ok(d, &["switch", "-q", "main"]);
        assert_eq!(git_dated_try(d, T0 + 30, way.begun).code, 1);
    });
    assert_whole("the start", &pair);
    pair
}

/// Git throws a staged file away with the abort, whatever its name. The engine can't name one whose name is no text before it, so
/// it refuses, and what it advises keeps the file.
#[cfg(unix)]
#[test]
fn a_staged_file_with_a_name_that_is_no_text_is_unstaged_first_and_kept() {
    if !holds_names_that_are_no_text("staged files with a name that is no text") {
        return;
    }
    let stage = |d: &Path| drop(git_ok(d, &["add", "-A", "--", "n?.txt"]));
    for way in &WAYS_BACK {
        // (a deletion loses nothing, so what is asked before does not refuse it)
        for (what, on_main, mine) in [
            ("new", None, Some("mine\n")),
            ("changed", Some("main\n"), Some("mine\n")),
            ("deleted", Some("main\n"), None),
        ] {
            let what = format!("{what}, {:?}", way.by_git);
            let sb = Sandbox::new("abort_no_text_staged");
            let pair = stopped_beside_no_text(&sb, way, on_main, None);
            pair.both(|d| {
                match mine {
                    Some(text) => write_no_text(d, text),
                    None => std::fs::remove_file(no_text(d)).unwrap(),
                }
                stage(d);
            });
            let refused = |at: usize| {
                format!(
                    "Simple Git Desktop can't {} yet: another program staged 'n\\xff.txt', whose name is not UTF-8 text. \
                     Nothing was changed. Unstage it in that program, for example with `git restore --staged`, and {}.",
                    way.named[at], way.again[at]
                )
            };
            let d = &pair.native;
            let all = || (worktree_files(d), index_bytes(d), git_files(d), whole(d));
            let start = all();
            match (way.asks)(d) {
                Err(error) => assert_eq!(error.to_string(), refused(0), "{what}"),
                Ok(()) => assert!(mine.is_none(), "{what}: the file is not named"),
            }
            assert_eq!((way.ends)(d).expect_err(&what).to_string(), refused(1), "{what}");
            assert_eq!(all(), start, "{what}");

            pair.both(|d| {
                let unstaged =
                    common::command().current_dir(d).args(["restore", "--staged", "--"]).arg(no_text(d)).output();
                assert!(unstaged.unwrap().status.success(), "{what}");
            });
            (way.asks)(d).expect(&what);
            (way.ends)(d).unwrap_or_else(|error| panic!("{what}: {error:#}"));
            assert_eq!(git_dated_try(&pair.git, T0 + 40, way.by_git).code, 0, "{what}");
            assert_whole(&what, &pair);
            assert_eq!(std::fs::read_to_string(no_text(d)).ok().as_deref(), mine, "{what}: the person's file");
        }
    }
}

/// What the merge or the pick itself brought there is on the other branch. That goes back with Git, as the refusal says, and
/// leaves nothing in the folder.
#[cfg(unix)]
#[test]
fn a_name_that_is_no_text_from_the_other_branch_goes_back_with_git() {
    if !holds_names_that_are_no_text("files of the other branch with a name that is no text") {
        return;
    }
    for way in &WAYS_BACK {
        for (what, on_main) in [("brought", None), ("in conflict", Some("main\n"))] {
            let what = format!("{what}, {:?}", way.by_git);
            let sb = Sandbox::new("abort_no_text_brought");
            let pair = stopped_beside_no_text(&sb, way, on_main, Some("side\n"));
            let d = &pair.native;
            let all = || (worktree_files(d), index_bytes(d), git_files(d), whole(d));
            let start = all();
            let error = (way.ends)(d).expect_err(&what).to_string();
            let it = if way.named[1].starts_with("skip") { "skip" } else { "abort" };
            let said = format!(
                "Simple Git Desktop can't {} yet: the name of 'n\\xff.txt' is not UTF-8 text. Nothing was changed. You can {it} \
                 it with Git in a terminal.",
                way.named[1]
            );
            assert_eq!(error, said, "{what}");
            assert_eq!(all(), start, "{what}");
            assert_eq!(git_dated_try(d, T0 + 40, way.by_git).code, 0, "{what}");
            assert_eq!(std::fs::read_to_string(no_text(d)).ok().as_deref(), on_main, "{what}");
        }
    }
}

// ------------------------------------------------------------------------------------------------------- the count

const MERGED: [&str; 2] = ["b.txt", "new/n.txt"];

#[test]
fn the_count_names_what_is_nowhere_else() {
    let resolve: Edit = |d| {
        write(d, "a.txt", "mine\n");
        git_ok(d, &["add", "a.txt"]);
    };
    let cases: Vec<(&str, Edit, Edit, Vec<&str>)> = vec![
        ("untouched", |_| {}, |_| {}, vec![]),
        ("resolved", |_| {}, resolve, vec!["a.txt"]),
        ("half resolved", |_| {}, |d| write(d, "a.txt", "half\n"), vec!["a.txt"]),
        ("HEAD's side", |_| {}, |d| drop(git_ok(d, &["checkout", "-q", "HEAD", "--", "a.txt"])), vec![]),
        ("HEAD's side, not staged", |_| {}, |d| drop(git_ok(d, &["checkout", "-q", "--ours", "--", "a.txt"])), vec![]),
        ("the other side", |_| {}, |d| drop(git_ok(d, &["checkout", "-q", "--theirs", "--", "a.txt"])), vec!["a.txt"]),
        ("deleted", |_| {}, |d| std::fs::remove_file(d.join("a.txt")).unwrap(), vec![]),
        ("a staged deletion", |_| {}, |d| drop(git_ok(d, &["rm", "-q", "keep.txt"])), vec![]),
        ("not staged", |_| {}, |d| write(d, "keep.txt", "mine\n"), vec![]),
        (
            "git add -A takes what was there before",
            |d| {
                write(d, "keep.txt", "before\n");
                write(d, "notes.txt", "never added\n");
            },
            |d| {
                write(d, "a.txt", "mine\n");
                git_ok(d, &["add", "-A"]);
            },
            vec!["a.txt", "keep.txt", "notes.txt"],
        ),
        (
            "a new file that the status was told not to look at",
            |_| {},
            |d| {
                write(d, "mine.txt", "mine\n");
                git_ok(d, &["add", "mine.txt"]);
                git_ok(d, &["update-index", "--assume-unchanged", "mine.txt"]);
            },
            vec!["mine.txt"],
        ),
        (
            "a new file that was only announced",
            |_| {},
            |d| {
                write(d, "mine.txt", "mine\n");
                git_ok(d, &["add", "-N", "mine.txt"]);
            },
            vec!["mine.txt"],
        ),
    ];
    for (what, before, after, expected) in cases {
        let sb = Sandbox::new("abort_count");
        let pair = stopped_merge(&sb, &[], before);
        after(&pair.native);
        let start = whole(&pair.native);
        assert_eq!(count(&pair.native), expected, "{what}");
        assert_eq!(whole(&pair.native), start, "{what}: the count changed something");
    }
}

/// A submodule in conflict is no loss, but a file that somebody put where its folder was is one.
#[test]
fn a_file_in_place_of_a_submodule_in_conflict_counts() {
    let sb = Sandbox::new("abort_count_submodule");
    let pair = Pair::empty(&sb);
    let d = &pair.native;
    two_branches(d);
    let commits = ["main", "side", "main~1"].map(|name| git_ok(d, &["rev-parse", name]).trim().to_string());
    let link = |commit: &str, branch: &str| {
        git_ok(d, &["switch", "-q", branch]);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("160000,{commit},sub")]);
        git_dated_ok(d, T0 + 25, &["commit", "-q", "-m", "a submodule"]);
    };
    link(&commits[0], "main");
    link(&commits[1], "side");
    git_ok(d, &["switch", "-q", "main"]);
    assert_eq!(git_dated_try(d, T0 + 30, &["merge", "-q", "side"]).code, 1);
    assert!(git_ok(d, &["ls-files", "-u"]).contains("\tsub"));
    assert_eq!(count(d), Vec::<String>::new());
    std::fs::remove_dir(d.join("sub")).unwrap();
    write(d, "sub", "mine\n");
    assert_eq!(count(d), ["sub"]);
}

/// When it cannot be told what the merge left, everything that is not HEAD's counts.
#[test]
fn the_count_takes_everything_when_auto_merge_is_not_this_merges() {
    let cases: [(&str, Edit); 5] = [
        ("gone", |d| std::fs::remove_file(git_dir(d).join("AUTO_MERGE")).unwrap()),
        ("no id", |d| write(&git_dir(d), "AUTO_MERGE", "nothing\n")),
        ("no such tree", |d| write(&git_dir(d), "AUTO_MERGE", &format!("{}\n", "12".repeat(20)))),
        ("without the file in conflict", |d| {
            let tree = git_ok(d, &["rev-parse", "side:new"]);
            write(&git_dir(d), "AUTO_MERGE", &tree);
        }),
        ("from another time", |d| {
            let file = std::fs::File::options().write(true).open(git_dir(d).join("AUTO_MERGE")).unwrap();
            file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600)).unwrap();
        }),
    ];
    for (what, after) in cases {
        let sb = Sandbox::new("abort_count_all");
        let pair = stopped_merge(&sb, &[], |_| {});
        assert_eq!(count(&pair.native), Vec::<String>::new());
        after(&pair.native);
        let found = count(&pair.native);
        assert!(found.contains(&"a.txt".to_string()), "{what}: {found:?}");
        for path in MERGED {
            assert!(found.contains(&path.to_string()), "{what}: {found:?}");
        }
        assert!(!found.iter().any(|path| path == "keep.txt" || path == "gone.txt"), "{what}: {found:?}");
    }
}

#[test]
fn more_than_was_confirmed_stops_the_abort() {
    let sb = Sandbox::new("abort_count_more");
    let pair = stopped_merge(&sb, &[], |_| {});
    let native = &pair.native;
    write(native, "a.txt", "mine\n");
    let confirmed = count(native);
    write(native, "keep.txt", "staged since\n");
    git_ok(native, &["add", "keep.txt"]);
    let start = whole(native);
    let error = abort_merge(native, &confirmed).unwrap_err().to_string();
    assert_eq!(
        error,
        "error: more would be lost than you confirmed: keep.txt. Nothing was changed; look at the files and abort the \
         merge again."
    );
    // as many paths, but others
    assert!(abort_merge(native, &["a.txt".into(), "other".into()]).is_err());
    assert_eq!(whole(native), start);
    abort_merge(native, &count(native)).expect("confirmed");
    assert_eq!(read(native, "a.txt"), "1\nmain\n3\n");
}

// ------------------------------------------------------------------------------------------- --autostash, and stops

#[test]
fn an_abort_puts_the_autostash_back_as_git_does() {
    let cases: [(&str, Edit, Edit, &str); 3] = [
        ("not staged", |d| write(d, "keep.txt", "before\n"), |_| {}, BACK),
        (
            "staged, with a new file",
            |d| {
                write(d, "keep.txt", "before\n");
                write(d, "mine.txt", "mine\n");
                git_ok(d, &["add", "-A"]);
            },
            |_| {},
            "Your changes that were put aside are back. Stage again what you had staged.",
        ),
        (
            "something is in the way",
            |d| write(d, "keep.txt", "before\n"),
            |d| write(d, "keep.txt", "changed since\n"),
            LISTED,
        ),
    ];
    for (what, before, after, sentence) in cases {
        let sb = Sandbox::new("abort_autostash");
        let pair = stopped_merge(&sb, &["--autostash"], before);
        assert!(git_dir(&pair.native).join("MERGE_AUTOSTASH").exists());
        pair.both(after);
        let said = both_abort(what, &pair);
        assert_eq!(said.len(), 1, "{what}: {said:?}");
        assert!(said[0].starts_with(sentence), "{what}: {said:?}");
        let stashes = |d: &Path| git_ok(d, &["stash", "list"]);
        assert_eq!(stashes(&pair.git), stashes(&pair.native), "{what}");
    }
}

const BACK: &str = "Your changes that were put aside are back.";
const LISTED: &str =
    "Your changes that were put aside could not be put back. They are safe in the stash list as \"autostash\".";

fn has_aside(d: &Path) -> bool {
    git_dir(d).join("MERGE_AUTOSTASH").exists()
}

fn stashes(d: &Path) -> String {
    git_ok(d, &["stash", "list"])
}

/// The conflict in `a.txt` is solved.
fn solve(d: &Path) {
    write(d, "a.txt", "solved\n");
    git_ok(d, &["add", "a.txt"]);
}

fn commit(d: &Path, cancel: &Cancel) -> anyhow::Result<Vec<String>> {
    let request = CommitRequest { message: "joined".into(), default_identity: None };
    sgd_core::native_write::commit(&native_dated(T0 + 40), &location(d), &request, cancel).map(|made| made.notices)
}

fn commit_by_git(d: &Path) -> Out {
    git_dated_try(d, T0 + 40, &["commit", "-q", "-m", "joined"])
}

/// Both commit what is staged. What the engine told the person.
fn both_commit(what: &str, pair: &Pair) -> Vec<String> {
    let by_git = commit_by_git(&pair.git);
    assert_eq!(by_git.code, 0, "{what}: {}", by_git.text());
    commit(&pair.native, &Cancel::new()).unwrap_or_else(|error| panic!("{what}: {error:#}"))
}

/// A change of `keep.txt` lies in `MERGE_AUTOSTASH`, and no merge is in progress.
fn put_aside(d: &Path) {
    write(d, "keep.txt", "before\n");
    let id = git_dated_ok(d, T0 + 35, &["stash", "create"]);
    git_ok(d, &["checkout", "-q", "--", "keep.txt"]);
    write(&git_dir(d), "MERGE_AUTOSTASH", &id);
}

#[test]
fn a_commit_brings_back_what_the_merge_put_aside_as_git_does() {
    let cases: [(&str, &[&str], Edit, Edit, &str); 6] = [
        ("not staged", &[], |d| write(d, "keep.txt", "before\n"), |_| {}, BACK),
        (
            "staged, with a new file",
            &[],
            |d| {
                write(d, "keep.txt", "before\n");
                write(d, "mine.txt", "mine\n");
                git_ok(d, &["add", "-A"]);
            },
            |_| {},
            "Your changes that were put aside are back. Stage again what you had staged.",
        ),
        ("deleted", &[], |d| std::fs::remove_file(d.join("keep.txt")).unwrap(), |_| {}, BACK),
        (
            "something else staged since",
            &[],
            |d| write(d, "keep.txt", "before\n"),
            |d| {
                write(d, "more.txt", "more\n");
                git_ok(d, &["add", "more.txt"]);
            },
            BACK,
        ),
        ("a squash, with no merge in progress", &["--squash"], |d| write(d, "keep.txt", "before\n"), |_| {}, BACK),
        (
            "something is in the way",
            &[],
            |d| write(d, "keep.txt", "before\n"),
            |d| write(d, "keep.txt", "changed since\n"),
            LISTED,
        ),
    ];
    for (what, options, before, after, sentence) in cases {
        let sb = Sandbox::new("commit_autostash");
        let options: Vec<&str> = options.iter().copied().chain(["--autostash"]).collect();
        let pair = stopped_merge(&sb, &options, before);
        pair.both(|d| {
            assert!(has_aside(d), "{what}");
            solve(d);
            after(d);
        });
        let said = both_commit(what, &pair);
        assert_whole(what, &pair);
        assert_eq!(said.len(), 1, "{what}: {said:?}");
        assert!(said[0].starts_with(sentence), "{what}: {said:?}");
        assert_eq!((stashes(&pair.git), has_aside(&pair.native)), (stashes(&pair.native), false), "{what}");
    }
}

/// A stated difference: Git writes the conflicts into the files, beside the entry of the stash list. Here the files stay as the
/// commit has them.
#[test]
fn what_conflicts_with_the_commit_goes_to_the_stash_list_only() {
    let sb = Sandbox::new("commit_autostash_conflict");
    let pair = stopped_merge(&sb, &["--autostash"], |d| {
        write(d, "b.txt", "mine\n");
        write(d, "keep.txt", "before\n");
    });
    pair.both(solve);
    let said = both_commit("a conflict", &pair);
    assert!(said.len() == 1 && said[0].starts_with(LISTED), "{said:?}");
    assert_eq!(git_ok(&pair.git, &["status", "--porcelain"]), "UU b.txt\nM  keep.txt\n");
    assert_eq!(git_ok(&pair.native, &["status", "--porcelain"]), "");
    assert_eq!((stashes(&pair.native), has_aside(&pair.native)), (stashes(&pair.git), false));
    assert!(stashes(&pair.native).ends_with(": autostash\n"));
}

#[test]
fn a_commit_that_a_hook_refuses_leaves_what_was_put_aside() {
    for hook in ["pre-commit", "commit-msg"] {
        let sb = Sandbox::new("commit_autostash_hook");
        let pair = stopped_merge(&sb, &["--autostash"], |d| write(d, "keep.txt", "before\n"));
        pair.both(|d| {
            solve(d);
            std::fs::create_dir_all(git_dir(d).join("hooks")).unwrap();
            common::write_hook(git_dir(d).join("hooks").join(hook), "#!/bin/sh\nexit 1\n").unwrap();
        });
        assert_ne!(commit_by_git(&pair.git).code, 0, "{hook}");
        commit(&pair.native, &Cancel::new()).expect_err(hook);
        assert_whole(hook, &pair);
        assert!(has_aside(&pair.native) && read(&pair.native, "keep.txt") == "k\n", "{hook}");
        pair.both(|d| std::fs::remove_file(git_dir(d).join("hooks").join(hook)).unwrap());
        assert_eq!(both_commit(hook, &pair), [BACK], "{hook}");
        assert_whole(hook, &pair);
    }
}

/// The commit stands. With a `reference-transaction` hook, which the changes would have to ask, Cancel holds for them too: they
/// stay where they are, and that is what the person reads.
#[test]
fn a_cancel_in_post_commit_says_where_the_changes_are() {
    for asks in [false, true] {
        let sb = Sandbox::new("commit_autostash_cancel");
        let pair = stopped_merge(&sb, &["--autostash"], |d| write(d, "keep.txt", "before\n"));
        let d = &pair.native;
        solve(d);
        let (hooks, before) = (git_dir(d).join("hooks"), head_id(d));
        std::fs::create_dir_all(&hooks).unwrap();
        common::write_hook(hooks.join("post-commit"), "#!/bin/sh\n: > .git/hangs\nexec sleep 60\n").unwrap();
        if asks {
            common::write_hook(hooks.join("reference-transaction"), "#!/bin/sh\nexit 0\n").unwrap();
        }
        let (cancel, start) = (Cancel::new(), std::time::Instant::now());
        let said = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !git_dir(d).join("hangs").exists() && start.elapsed().as_secs() < 50 {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                cancel.cancel();
            });
            commit(d, &cancel).expect("the commit stands")
        });
        assert!(start.elapsed().as_secs() < 50, "the hook was waited for");
        assert_ne!(head_id(d), before);
        let last = said.last().expect("a sentence");
        assert_eq!((has_aside(d), stashes(d).as_str()), (asks, ""), "{said:?}");
        assert_eq!(read(d, "keep.txt"), if asks { "k\n" } else { "before\n" }, "{said:?}");
        if asks {
            let id = read(&git_dir(d), "MERGE_AUTOSTASH");
            assert!(last.contains(&format!("They are in the stash commit {}.", id.trim())), "{said:?}");
            // the next commit brings them back
            write(d, "more.txt", "more\n");
            git_ok(d, &["add", "more.txt"]);
            std::fs::remove_file(hooks.join("post-commit")).unwrap();
            assert_eq!(commit(d, &Cancel::new()).unwrap(), [BACK]);
            assert_eq!(read(d, "keep.txt"), "before\n");
        } else {
            assert_eq!(last, BACK);
        }
    }
}

/// Both stopped at the first of three commits, solved, with something put aside. The third changes `third`.
fn several_picks(sb: &Sandbox, third: &str) -> Pair {
    let pair = Pair::empty(sb);
    pair.both(|d| {
        two_branches(d);
        git_ok(d, &["switch", "-q", "side"]);
        for (n, name) in ["second.txt", third].into_iter().enumerate() {
            write(d, name, "of the pick\n");
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, T0 + 25 + n as i64, &["commit", "-q", "-m", name]);
        }
        git_ok(d, &["switch", "-q", "main"]);
        put_aside(d);
        assert_eq!(git_dated_try(d, T0 + 30, &["cherry-pick", "main..side"]).code, 1);
        solve(d);
    });
    assert_whole("the start", &pair);
    pair
}

fn pick_on(pair: &Pair, step: &str) -> (Out, CherryPickResult) {
    let (git, at, cancel) = (native_dated(T0 + 40), pair.location(), Cancel::new());
    let ours = match step {
        "--continue" => git.continue_cherry_pick(&at, None, &cancel),
        _ => git.skip_cherry_pick(&at, None, &cancel),
    };
    (git_dated_try(&pair.git, T0 + 40, &["-c", "core.editor=true", "cherry-pick", step]), ours.expect(step))
}

/// [`assert_whole`] but for `AUTO_MERGE`, which names what the changes were merged into: after the first commit with Git, at the
/// end here.
fn assert_same_end(what: &str, pair: &Pair) {
    let end = |d: &Path| -> Vec<String> {
        whole(d).lines().filter(|line| !line.starts_with("[AUTO_MERGE]")).map(String::from).collect()
    };
    assert_eq!(end(&pair.git), end(&pair.native), "{what}");
}

/// Git brings them back after the first commit, and picks the others over them. The end is the same.
#[test]
fn a_pick_that_goes_on_brings_back_what_was_put_aside_at_its_end() {
    let sb = Sandbox::new("pick_autostash");
    let pair = several_picks(&sb, "third.txt");
    let (by_git, ours) = pick_on(&pair, "--continue");
    assert!(by_git.code == 0 && by_git.stderr.contains("Applied autostash."), "{}", by_git.text());
    assert_eq!((ours.stop, ours.notices), (None, vec![BACK.to_string()]));
    assert_same_end("continue", &pair);
    assert_eq!(read(&pair.native, "keep.txt"), "before\n");

    // by hand, and then on
    let sb = Sandbox::new("pick_autostash_by_hand");
    let pair = several_picks(&sb, "third.txt");
    let said = both_commit("by hand", &pair);
    assert_eq!(said, ["Your changes that were put aside come back when the cherry-pick is over."]);
    assert_eq!((read(&pair.git, "keep.txt"), read(&pair.native, "keep.txt")), ("before\n".into(), "k\n".into()));
    let (by_git, ours) = pick_on(&pair, "--continue");
    assert_eq!((by_git.code, ours.stop, ours.notices), (0, None, vec![BACK.to_string()]));
    assert_same_end("by hand", &pair);
}

/// A stated difference: Git stops at the third commit, because the changes it brought back are in its way.
#[test]
fn what_was_put_aside_does_not_stop_the_picks_that_are_left() {
    let sb = Sandbox::new("pick_autostash_in_the_way");
    let pair = several_picks(&sb, "keep.txt");
    let (by_git, ours) = pick_on(&pair, "--continue");
    assert!(by_git.code == 128 && by_git.stderr.contains("would be overwritten by merge"), "{}", by_git.text());
    assert_eq!((ours.stop, ours.created.len()), (None, 3));
    assert!(ours.notices.len() == 1 && ours.notices[0].starts_with(LISTED), "{:?}", ours.notices);
    let d = &pair.native;
    assert_eq!((read(d, "keep.txt"), stashes(d).as_str()), ("of the pick\n".into(), "stash@{0}: autostash\n"));
}

#[test]
fn a_skip_and_an_abort_of_a_pick_list_what_was_put_aside() {
    let sb = Sandbox::new("pick_autostash_skip");
    let pair = several_picks(&sb, "third.txt");
    let (by_git, ours) = pick_on(&pair, "--skip");
    assert_eq!((by_git.code, ours.stop), (0, None), "{}", by_git.text());
    assert!(ours.notices.iter().any(|said| said.contains("Your changes are safe in the stash.")), "{:?}", ours.notices);
    assert_whole("skip", &pair);

    let sb = Sandbox::new("pick_autostash_abort");
    let pair = several_picks(&sb, "third.txt");
    assert_eq!(git_dated_try(&pair.git, T0 + 40, &["cherry-pick", "--abort"]).code, 0);
    let git = native_dated(T0 + 40);
    let said = git.abort_cherry_pick_noticing(&pair.location(), None, &Cancel::new()).unwrap();
    assert!(said.iter().any(|said| said.contains("Your changes are safe in the stash.")), "{said:?}");
    assert_whole("abort", &pair);
    assert_eq!(stashes(&pair.native), "stash@{0}: autostash\n");
}

/// An undo, a squash and a merge that the engine makes itself do not touch it (Git's commands bring it back or list it): the
/// next commit brings it back.
#[test]
fn other_writes_leave_what_was_put_aside_for_the_next_commit() {
    type Write = fn(&sgd_core::Git, &Path) -> anyhow::Result<()>;
    let writes: [(&str, Write); 3] = [
        ("undo", |git, d| git.undo_commit(&location(d), "main", &head_id(d)).map(drop)),
        ("squash", |git, d| {
            let commits = [git_ok(d, &["rev-parse", "HEAD~1"]).trim().to_string(), head_id(d)];
            git.squash_commits(&location(d), "main", &head_id(d), &commits, "squashed", None).map(drop)
        }),
        ("merge", |git, d| git.merge_branch(&location(d), "main", &head_id(d), "other", None, &Cancel::new())),
    ];
    for (what, act) in writes {
        let sb = Sandbox::new("other_writes_autostash");
        let pair = Pair::empty(&sb);
        let d = &pair.native;
        two_branches(d);
        git_ok(d, &["branch", "-q", "other"]);
        for (at, name) in [(22, "one.txt"), (23, "two.txt")] {
            write(d, name, "one\n");
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, T0 + at, &["commit", "-q", "-m", name]);
        }
        git_ok(d, &["switch", "-q", "other"]);
        write(d, "other.txt", "other\n");
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 24, &["commit", "-q", "-m", "other"]);
        git_ok(d, &["switch", "-q", "main"]);
        put_aside(d);
        act(&native_dated(T0 + 40), d).unwrap_or_else(|error| panic!("{what}: {error:#}"));
        assert!(has_aside(d) && read(d, "keep.txt") == "k\n", "{what}");
        write(d, "last.txt", "last\n");
        git_ok(d, &["add", "last.txt"]);
        assert_eq!(commit(d, &Cancel::new()).unwrap(), [BACK], "{what}");
        assert_eq!((read(d, "keep.txt").as_str(), has_aside(d)), ("before\n", false), "{what}");
    }
}

/// Git says nothing of one that is no id, and throws away one that names no stash. The commit is made all the same.
#[test]
fn what_was_put_aside_and_cannot_be_read_is_told() {
    for text in ["nothing\n".to_string(), format!("{}\n", "1".repeat(40))] {
        let sb = Sandbox::new("commit_autostash_unreadable");
        let pair = stopped_merge(&sb, &["--autostash"], |d| write(d, "keep.txt", "before\n"));
        pair.both(|d| {
            solve(d);
            write(&git_dir(d), "MERGE_AUTOSTASH", &text);
        });
        let said = both_commit(&text, &pair);
        assert!(said.len() == 1 && said[0].contains("could not be read"), "{said:?}");
        assert_eq!(read(&git_dir(&pair.native), "MERGE_AUTOSTASH"), text);
        assert_eq!(head_id(&pair.native), head_id(&pair.git));
    }
}

/// [`whole`] where a step that was done twice left the same reflog line twice.
fn once(text: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    lines.dedup();
    lines.join("\n")
}

/// Stopped after each step, by a crash or an error: until the merge is over another abort finishes it as Git's would have,
/// and the changes from before the merge are in the files, in the stash list or still in MERGE_AUTOSTASH.
#[test]
fn an_abort_of_a_merge_that_stopped_anywhere_can_be_finished() {
    let mut steps = STEPS.to_vec();
    steps.extend(["abort-merge:orig-head", "abort-merge:reflog", "abort-merge:state", "abort-merge:merge-head"]);
    let last = ["abort-merge:autostash", "abort-merge:autostash-file"];
    for step in steps.iter().chain(&last).copied() {
        for dies in [true, false] {
            let what = format!("{step}, dies {dies}");
            if step.starts_with("worktree:create") && !dies {
                continue;
            }
            let sb = Sandbox::new("abort_merge_again");
            let pair = stopped_merge(&sb, &["--autostash"], |d| write(d, "keep.txt", "before\n"));
            pair.both(|d| write(d, "a.txt", "half\n"));
            let native = &pair.native;
            let confirmed = count(native);
            assert_eq!(confirmed, ["a.txt"]);
            assert_eq!(abort_by_git(&pair.git).code, 0);
            if last.contains(&step) {
                // the merge is over: nothing is left to abort, and only the stash is on its way
                let mut said = Vec::new();
                let run = || {
                    said = abort_merge(native, &confirmed)?;
                    if dies { Ok(()) } else { anyhow::bail!("not an error for the caller") }
                };
                assert!(stopped_at(step, dies, run), "{what}: not reached");
                assert!(!git_dir(native).join("MERGE_HEAD").exists(), "{what}");
                let kept = git_dir(native).join("MERGE_AUTOSTASH").exists();
                let listed = !git_ok(native, &["stash", "list"]).is_empty();
                let back = read(native, "keep.txt") == "before\n";
                let expected = match (step, dies) {
                    ("abort-merge:autostash", true) => (true, false, false),
                    ("abort-merge:autostash", false) => (false, true, false),
                    _ => (true, false, true),
                };
                assert_eq!((kept, listed, back), expected, "{what}: {said:?}");
                if kept {
                    // the next switch puts it in the list
                    git_ok(native, &["checkout", "-q", "--", "keep.txt"]);
                    let git = native_dated(T0 + 60);
                    sgd_core::native_write::switch_branch(&git, &location(native), "side", &Cancel::new()).unwrap();
                    assert!(git_ok(native, &["stash", "list"]).contains("autostash"), "{what}");
                }
                continue;
            }
            let reached = stopped_at(step, dies, || abort_merge(native, &confirmed).map(|_| ()));
            assert!(reached, "{what}: not reached");
            assert!(git_dir(native).join("MERGE_HEAD").exists(), "{what}");
            assert!(git_dir(native).join("MERGE_AUTOSTASH").exists(), "{what}");
            let again = count(native);
            assert!(again.iter().all(|path| confirmed.contains(path)), "{what}: {again:?}");
            abort_merge(native, &confirmed).unwrap_or_else(|error| panic!("{what}: {error:#}"));
            let (by_git, ours) = (once(&whole(&pair.git)), once(&whole(native)));
            assert!(by_git == ours, "{what}: differs from Git's\n--- git\n{by_git}\n--- native\n{ours}");
        }
    }
}

/// A file that cannot be deleted stays, with a sentence, and the abort is done.
#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_deleted_is_left_with_a_notice() {
    use std::os::unix::fs::PermissionsExt;
    let sb = Sandbox::new("abort_merge_stuck");
    let pair = stopped_merge(&sb, &[], |_| {});
    let rights = |mode: u32| {
        pair.both(|d| std::fs::set_permissions(d.join("new"), std::fs::Permissions::from_mode(mode)).unwrap());
    };
    rights(0o555);
    if std::fs::write(pair.git.join("new/probe"), "").is_ok() {
        evidence("abort of a merge", "not run: a folder's rights stop nothing here");
        return;
    }
    let by_git = abort_by_git(&pair.git);
    let said = abort_merge(&pair.native, &[]);
    rights(0o755);
    assert_eq!(by_git.code, 0);
    let said = said.unwrap();
    assert!(said.len() == 1 && said[0].contains("new/n.txt could not be removed"), "{said:?}");
    assert_whole("stuck", &pair);
}

/// Somebody saves a file in conflict while the abort is at work: until the files are written it is seen, and kept.
#[test]
fn a_file_saved_while_a_merge_is_aborted_is_not_lost() {
    let mut lost = Vec::new();
    for step in ["abort:locked", "abort:between", "abort:settled", "worktree:removals", "worktree:writes"] {
        let sb = Sandbox::new("abort_merge_saved");
        let pair = stopped_merge(&sb, &[], |_| {});
        let native = pair.native.clone();
        assert_eq!(count(&native), Vec::<String>::new());
        let hit = std::rc::Rc::new(std::cell::Cell::new(false));
        let (seen, file) = (hit.clone(), native.join("a.txt"));
        set_failpoint(Some(Box::new(move |name| {
            if name == step {
                seen.set(true);
                std::fs::write(&file, "saved meanwhile\n").unwrap();
            }
            None
        })));
        let outcome = abort_merge(&native, &[]);
        set_failpoint(None);
        assert!(hit.get(), "{step} was not reached");
        println!("{step}: {outcome:?}");
        if read(&native, "a.txt") != "saved meanwhile\n" {
            lost.push(step);
        }
        // before the first file is written nothing else has changed either
        if step.starts_with("abort:") && !lost.contains(&step) {
            assert!(outcome.is_err(), "{step}");
            assert!(git_dir(&native).join("MERGE_HEAD").exists(), "{step}");
            assert_eq!(read(&native, "b.txt"), "b of side\n", "{step}");
            assert!(lock_files(&native).is_empty(), "{step}");
        }
    }
    assert!(lost.is_empty(), "lost when saved at {lost:?}");
}

/// A program changes a file in conflict, keeps its size and puts its time back or not. What the abort reads first is what counts: a
/// change before that is the person's resolution, which is stored and given up as by Git; after it the file is not what was
/// stored, and stays. That the index or its lock are younger than the file changes nothing.
#[test]
fn a_change_behind_the_same_size_and_time_is_seen_by_an_abort() {
    fn change(d: &Path, puts_back: bool) -> String {
        let (file, there) = (d.join("a.txt"), read(d, "a.txt"));
        let text = there.replace("main", "mine");
        assert!(text != there && text.len() == there.len(), "the premise: {there}");
        let was = std::fs::metadata(&file).unwrap().modified().unwrap();
        std::fs::write(&file, &text).unwrap();
        if puts_back {
            set_time(&file, was);
            assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), was);
        }
        text
    }
    let rows = ["abort:locked", "abort:settled"].into_iter().flat_map(|step| {
        ["index", "index.lock"]
            .into_iter()
            .flat_map(move |young| [true, false].map(|puts_back| (step, young, puts_back)))
    });
    for (step, young, puts_back) in rows {
        let sb = Sandbox::new("abort_merge_put_back");
        let pair = stopped_merge(&sb, &[], |_| {});
        // (one that is younger than the files trusts their times)
        let make_young = move |d: &Path| {
            set_time(&git_dir(d).join(young), std::time::SystemTime::now() + std::time::Duration::from_secs(5));
        };
        if young == "index" {
            pair.both(make_young);
        }
        let (text, native) = (change(&pair.git, puts_back), pair.native.clone());
        set_failpoint(Some(Box::new(move |name| {
            if name == "abort:locked" && young == "index.lock" {
                make_young(&native);
            }
            if name == step {
                change(&native, puts_back);
            }
            None
        })));
        let outcome = abort_merge(&pair.native, &["a.txt".to_string()]);
        set_failpoint(None);
        if step == "abort:locked" {
            outcome.unwrap();
            let id = git_ok(&pair.git, &["hash-object", "a.txt"]);
            assert_eq!(git_ok(&pair.native, &["cat-file", "blob", id.trim()]), text, "stored");
            assert_eq!(abort_by_git(&pair.git).code, 0);
            assert_whole(&format!("{step}, {young}, the time put back: {puts_back}"), &pair);
        } else {
            outcome.unwrap_err();
            assert_eq!(read(&pair.native, "a.txt"), text, "kept");
            assert!(git_dir(&pair.native).join("MERGE_HEAD").exists(), "still in the merge");
        }
    }
}

fn set_time(file: &Path, time: std::time::SystemTime) {
    std::fs::File::options().write(true).open(file).unwrap().set_modified(time).unwrap();
}

/// What an abort has stored is read once more only when the file is as new as the lock of the index, to the second: then its times
/// don't tell that nobody has written to it since. (The index is as new as the files here, as a merge leaves it.) The system
/// counts how often a file is opened before it is deleted.
#[cfg(target_os = "linux")]
#[test]
fn an_abort_reads_a_file_again_only_when_it_is_as_new_as_the_lock() {
    use std::time::Duration;
    for (converts, later, is_read_again) in
        [("false", 1, false), ("true", 1, false), ("false", 0, true), ("true", 0, true)]
    {
        let what = format!("core.autocrlf={converts}, the lock {later} s later");
        let sb = Sandbox::new("abort_merge_reads");
        let pair = stopped_merge(&sb, &[], |d| drop(git_ok(d, &["config", "core.autocrlf", converts])));
        let native = pair.native.clone();
        let file = native.join("a.txt");
        let time = std::fs::metadata(&file).unwrap().modified().unwrap();
        set_time(&git_dir(&native).join("index"), time);
        set_failpoint(Some(Box::new(move |name| {
            if name == "abort:locked" {
                set_time(&git_dir(&native).join("index.lock"), time + Duration::from_secs(later));
            }
            None
        })));
        let lost = count(&pair.native);
        let watch = Watch::on(&pair.native);
        let outcome = abort_merge(&pair.native, &lost);
        set_failpoint(None);
        outcome.unwrap();
        let opened = watch.opened_before_it_went("a.txt");
        assert_eq!(opened > 1, is_read_again, "{what}: opened {opened} times");
        assert!(opened > 0, "{what}: the premise");
        assert_eq!(abort_by_git(&pair.git).code, 0);
        assert_whole(&what, &pair);
    }
}

/// The system's list of what happens to the files of one folder.
#[cfg(target_os = "linux")]
struct Watch(std::fs::File);

#[cfg(target_os = "linux")]
impl Watch {
    fn on(folder: &Path) -> Watch {
        use std::os::fd::FromRawFd;
        let name = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(folder.as_os_str())).unwrap();
        // SAFETY: plain system calls; the descriptor is new, and the file alone has it from here on.
        let list = unsafe {
            let list = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
            assert!(list >= 0, "{}", std::io::Error::last_os_error());
            std::fs::File::from_raw_fd(list)
        };
        // SAFETY: an open descriptor and a text that ends with a zero.
        let watch = unsafe {
            let list = std::os::fd::AsRawFd::as_raw_fd(&list);
            libc::inotify_add_watch(list, name.as_ptr(), libc::IN_OPEN | libc::IN_DELETE)
        };
        assert!(watch >= 0, "{}", std::io::Error::last_os_error());
        Watch(list)
    }

    fn opened_before_it_went(mut self, file: &str) -> usize {
        use std::io::Read;
        const HEAD: usize = std::mem::size_of::<libc::inotify_event>();
        let (mut events, mut part) = (Vec::new(), vec![0u8; 64 * 1024]);
        while let Ok(length @ 1..) = self.0.read(&mut part) {
            events.extend_from_slice(&part[..length]);
        }
        let (mut opened, mut rest) = (0, events.as_slice());
        while rest.len() >= HEAD {
            // (the watch, what happened, a number that joins two halves, the length of the name)
            let number = |at: usize| u32::from_ne_bytes(rest[at..at + 4].try_into().unwrap());
            let (happened, length) = (number(4), number(12) as usize);
            assert_eq!(happened & libc::IN_Q_OVERFLOW, 0, "the list is whole");
            let name = rest[HEAD..HEAD + length].split(|byte| *byte == 0).next().unwrap();
            if name == file.as_bytes() {
                if happened & libc::IN_DELETE != 0 {
                    return opened;
                }
                opened += 1;
            }
            rest = &rest[HEAD + length..];
        }
        panic!("{file} was not deleted")
    }
}

/// A `filter` attribute: it cannot be told whether the file is what the merge left, so it counts, and the abort is refused.
#[test]
fn a_file_in_conflict_with_a_filter_counts_and_nothing_changes() {
    let sb = Sandbox::new("abort_merge_filter");
    let pair = stopped_merge(&sb, &[], |d| {
        git_ok(d, &["config", "filter.x.smudge", "sed s/^/x/"]);
        git_ok(d, &["config", "filter.x.clean", "sed s/^x//"]);
        write(&git_dir(d), "info/attributes", "a.txt filter=x\n");
        std::fs::remove_file(d.join("a.txt")).unwrap();
        git_ok(d, &["checkout", "-q", "--", "a.txt"]);
    });
    let native = &pair.native;
    assert!(read(native, "a.txt").starts_with("x1\n"));
    let start = whole(native);
    assert_eq!(count(native), ["a.txt"]);
    let error = abort_merge(native, &[]).unwrap_err().to_string();
    assert!(error.contains("more would be lost than you confirmed: a.txt."), "{error}");
    assert_eq!(whole(native), start);
    let error = format!("{:#}", abort_merge(native, &count(native)).unwrap_err());
    assert!(error.contains("a.txt") && error.contains("filter"), "{error}");
    assert_eq!(whole(native), start);
}

#[test]
fn a_branch_without_a_commit_is_refused_by_name() {
    let sb = Sandbox::new("abort_merge_unborn");
    let pair = stopped_merge(&sb, &[], |_| {});
    let native = &pair.native;
    git_ok(native, &["symbolic-ref", "HEAD", "refs/heads/unborn"]);
    let files = (worktree_files(native), index_bytes(native), git_files(native));
    let counted = native_dated(T0).count_lost_with_merge(&location(native)).map(|_| ());
    for outcome in [counted, abort_merge(native, &[]).map(|_| ())] {
        let error = outcome.unwrap_err();
        assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
        assert!(error.to_string().contains("the branch has no commit yet"), "{error:#}");
    }
    assert_eq!((worktree_files(native), index_bytes(native), git_files(native)), files);
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}

/// An object may be missing that belongs to a file which the abort leaves alone. Git goes on without the content of such a file
/// (it says "invalid object" where it cannot make the tree of the folder then), and without the tree of a folder that the index
/// remembers. It stops where it has to read that tree, with nothing changed.
#[test]
fn an_object_that_an_abort_does_not_need_may_be_missing() {
    let rows = [
        ("HEAD:keep.txt", true, true),
        ("HEAD:folder/one.txt", true, true),
        ("HEAD:folder/one.txt", false, true),
        ("HEAD:folder", true, true),
        ("HEAD:folder", false, false),
    ];
    for (object, remembers_the_folder, goes_on) in rows {
        for is_merge in [true, false] {
            let what = format!("merge {is_merge}, without {object}, remembers the folder {remembers_the_folder}");
            let sb = Sandbox::new("abort_missing_object");
            let folder = |d: &Path| {
                write(d, "folder/one.txt", "one\n");
                write(d, "folder/two.txt", "two\n");
                git_ok(d, &["add", "folder"]);
                git_dated_ok(d, T0 + 25, &["commit", "-q", "-m", "folder"]);
            };
            let pair = if is_merge { stopped_merge(&sb, &[], folder) } else { stopped_pick(&sb, folder) };
            pair.both(|d| {
                if !remembers_the_folder {
                    git_ok(d, &["rm", "-q", "--cached", "folder/two.txt"]);
                    git_ok(d, &["add", "folder/two.txt"]);
                }
            });
            let start = whole(&pair.native);
            let object = |d: &Path| {
                let id = git_ok(d, &["rev-parse", object]).trim().to_string();
                git_dir(d).join("objects").join(&id[..2]).join(&id[2..])
            };
            let away = |d: &Path| d.with_extension("missing");
            let files = [&pair.git, &pair.native].map(|d| (object(d), away(d)));
            files.iter().for_each(|(file, away)| std::fs::rename(file, away).unwrap());
            let by_git = match is_merge {
                true => abort_by_git(&pair.git),
                false => git_dated_try(&pair.git, T0 + 40, &["cherry-pick", "--abort"]),
            };
            assert_eq!(by_git.code == 0, goes_on, "{what}: Git says {}", by_git.text());
            let ours = match is_merge {
                true => native().count_lost_with_merge(&location(&pair.native)).and_then(|lost| {
                    assert!(lost.is_empty(), "{what}: {lost:?}");
                    abort_merge(&pair.native, &lost).map(|_| ())
                }),
                false => abort_pick(&pair.native),
            };
            assert_eq!(ours.is_ok(), goes_on, "{what}: {ours:?}");
            files.iter().for_each(|(file, away)| std::fs::rename(away, file).unwrap());
            assert_whole(&what, &pair);
            assert_eq!(whole(&pair.native) != start, goes_on, "{what}");
        }
    }
}

/// Conflicts in 24 folders, at two depths: changed on both sides, or removed on one. They go back as with Git, and so they do
/// when the tree of what the merge left in one of the folders is gone. Then each file counts as the person's, but for the four that
/// only `side` removed: they hold what the commit has. Without the commit's tree of such a folder both stop, with nothing changed.
#[test]
fn conflicts_in_many_folders_go_back_as_with_git() {
    let path =
        |n: usize| if n.is_multiple_of(2) { format!("f{n:02}/a.txt") } else { format!("below/more/f{n:02}/a.txt") };
    let change = |d: &Path, who: &str, removed: usize| {
        for n in 0..24 {
            match n % 6 == removed {
                true => std::fs::remove_file(d.join(path(n))).unwrap(),
                false => write(d, &path(n), &format!("1\n{who} {n}\n3\n")),
            }
        }
        git_dated_ok(d, T0 + 10, &["commit", "-q", "-am", who]);
    };
    for (gone, goes_on, lost) in [(None, true, 1), (Some("AUTO_MERGE:f06"), true, 20), (Some("HEAD:f06"), false, 1)] {
        for command in ["merge", "cherry-pick"] {
            let what = format!("{command}, without {gone:?}");
            let sb = Sandbox::new("abort_many_folders");
            let pair = Pair::empty(&sb);
            pair.both(|d| {
                for n in 0..24 {
                    write(d, &path(n), &format!("1\nbase {n}\n3\n"));
                    write(d, &path(n).replace("a.txt", "other.txt"), &format!("other {n}\n"));
                }
                git_ok(d, &["add", "-A"]);
                git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
                git_ok(d, &["switch", "-q", "-c", "side"]);
                change(d, "side", 5);
                git_ok(d, &["switch", "-q", "main"]);
                change(d, "main", 4);
                assert_eq!(git_dated_try(d, T0 + 30, &[command, "side"]).code, 1);
                write(d, &path(7), "half done\n");
            });
            assert_whole("the start", &pair);
            let start = whole(&pair.native);
            let files = gone.map(|gone| {
                [&pair.git, &pair.native].map(|d| {
                    let id = git_ok(d, &["rev-parse", gone]).trim().to_string();
                    (git_dir(d).join("objects").join(&id[..2]).join(&id[2..]), d.with_extension("missing"))
                })
            });
            files.iter().flatten().for_each(|(file, away)| std::fs::rename(file, away).unwrap());
            let by_git = match command {
                "merge" => abort_by_git(&pair.git),
                _ => git_dated_try(&pair.git, T0 + 40, &["cherry-pick", "--abort"]),
            };
            assert_eq!(by_git.code == 0, goes_on, "{what}: Git says {}", by_git.text());
            let ours = match command {
                "merge" => native().count_lost_with_merge(&location(&pair.native)).and_then(|counted| {
                    assert_eq!(counted.len(), lost, "{what}: {counted:?}");
                    abort_merge(&pair.native, &counted).map(|_| ())
                }),
                _ => abort_pick(&pair.native),
            };
            assert_eq!(ours.is_ok(), goes_on, "{what}: {ours:?}");
            files.iter().flatten().for_each(|(file, away)| std::fs::rename(away, file).unwrap());
            assert_whole(&what, &pair);
            assert_eq!(whole(&pair.native) != start, goes_on, "{what}");
        }
    }
}

/// The attributes say which file Git LFS has, as with `git add`. A text that only looks like a pointer is a text: what a person made
/// of it in a conflict is stored in Git as it is, not in the store of Git LFS.
#[test]
fn a_text_like_a_pointer_is_taken_over_as_a_text() {
    let like = |digit: &str| {
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 12345\n", digit.repeat(64))
    };
    for (has_attribute, is_merge) in [(false, true), (false, false), (true, true), (true, false)] {
        let what = format!("attribute {has_attribute}, merge {is_merge}");
        let sb = Sandbox::new("abort_like_a_pointer");
        let both_have_it = |d: &Path| {
            for (branch, digit) in [("side", "1"), ("main", "2")] {
                git_ok(d, &["checkout", "-q", branch]);
                write(d, "like.txt", &like(digit));
                git_ok(d, &["add", "like.txt"]);
                git_dated_ok(d, T0 + 25, &["commit", "-q", "-m", "like"]);
            }
        };
        let pair = if is_merge { stopped_merge(&sb, &[], both_have_it) } else { stopped_pick(&sb, both_have_it) };
        pair.both(|d| {
            write(d, "like.txt", "mine\n");
            if has_attribute {
                write(d, ".git/info/attributes", "like.txt filter=lfs -text\n");
            }
        });
        let mine = git_ok(&pair.native, &["hash-object", "--no-filters", "like.txt"]);
        let said = if is_merge {
            both_abort(&what, &pair)
        } else {
            assert_eq!(git_dated_try(&pair.git, T0 + 40, &["cherry-pick", "--abort"]).code, 0, "{what}");
            let said = native_dated(T0 + 40).abort_cherry_pick_noticing(&location(&pair.native), None, &Cancel::new());
            let said = said.unwrap_or_else(|error| panic!("{what}: {error:#}"));
            assert_whole(&what, &pair);
            said
        };
        assert_eq!(
            said.iter().any(|said| said.contains("What like.txt held is kept")),
            has_attribute,
            "{what}: {said:?}"
        );
        assert_eq!(said.is_empty(), !has_attribute, "{what}: {said:?}");
        assert_eq!(git_dir(&pair.native).join("lfs").exists(), has_attribute);
        assert_eq!(git_try(&pair.native, &["cat-file", "-e", mine.trim()]).code == 0, !has_attribute);
    }
}

/// `core.safecrlf=true` stops `git add` where a checkout would not give the same line ends back. An abort throws the file away, so
/// Git does not ask, whatever line ends the file has. What was in it is stored all the same, converted.
#[test]
fn core_safecrlf_does_not_stop_an_abort() {
    for (autocrlf, edit) in
        [("true", None), ("true", Some("mine\r\nand mine\n")), ("input", Some("mine\r\nand mine\n"))]
    {
        for is_merge in [true, false] {
            let what = format!("autocrlf {autocrlf}, {edit:?}, merge {is_merge}");
            let sb = Sandbox::new("abort_safecrlf");
            let settings = |d: &Path| {
                git_ok(d, &["config", "core.autocrlf", autocrlf]);
                git_ok(d, &["config", "core.safecrlf", "true"]);
            };
            let pair = if is_merge { stopped_merge(&sb, &[], settings) } else { stopped_pick(&sb, settings) };
            pair.both(|d| edit.iter().for_each(|text| write(d, "a.txt", text)));
            if is_merge {
                assert_eq!(both_abort(&what, &pair), Vec::<String>::new(), "{what}");
            } else {
                let by_git = git_dated_try(&pair.git, T0 + 40, &["cherry-pick", "--abort"]);
                assert_eq!(by_git.code, 0, "{what}: {}", by_git.text());
                abort_pick(&pair.native).unwrap_or_else(|error| panic!("{what}: {error:#}"));
                assert_whole(&what, &pair);
            }
            if edit.is_some() {
                write(&pair.native, "kept", "mine\nand mine\n");
                let id = git_ok(&pair.native, &["hash-object", "--no-filters", "kept"]);
                git_ok(&pair.native, &["cat-file", "-e", id.trim()]);
            }
        }
    }
}

/// Three versions of `path` in the index, whatever else it has there.
fn versions(d: &Path, path: &str) {
    let entry = |(stage, text): (u32, &str)| {
        write(d, ".git/text", text);
        let id = git_ok(d, &["hash-object", "-w", "--no-filters", ".git/text"]);
        format!("100644 {} {stage}\t{path}\n", id.trim())
    };
    index_info(d, &[(1, "base\n"), (2, "ours\n"), (3, "theirs\n")].map(entry).concat());
}

/// The same for a submodule.
fn commits(d: &Path, path: &str) {
    let length = git_ok(d, &["rev-parse", "HEAD"]).trim().len();
    index_info(d, &["1", "2", "3"].map(|stage| format!("160000 {} {stage}\t{path}\n", stage.repeat(length))).concat());
}

fn index_info(d: &Path, entries: &str) {
    let mut git = common::command();
    git.current_dir(d).args(["update-index", "--index-info"]).stdin(std::process::Stdio::piped());
    let mut git = git.spawn().unwrap();
    std::io::Write::write_all(&mut git.stdin.take().unwrap(), entries.as_bytes()).unwrap();
    assert!(git.wait().unwrap().success());
}

/// A new entry of the index, whatever else it has at `path` and below.
fn entry(d: &Path, path: &str, text: &str) {
    write(d, ".git/text", text);
    let id = git_ok(d, &["hash-object", "-w", "--no-filters", ".git/text"]);
    git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("100644,{},{path}", id.trim())]);
}

/// A folder in the place of the file `name`, with one file in it.
fn folder_for(d: &Path, name: &str, file: &str) {
    std::fs::remove_file(d.join(name)).unwrap();
    write(d, &format!("{name}/{file}"), "mine\n");
}

/// The abort compares HEAD with the index once, before it takes over the files in conflict. That can take other entries out of the
/// index than the versions of the conflict: those below a file, the file where a folder is, and an ordinary entry of the same path.
/// Git's `update-index` writes such an index, and so does its `git add` of a file below a folder that somebody put in the place of
/// the file. Then everything ends as HEAD has it, too, and what was staged is named before.
///
/// `a.txt` is as the merge left it. That is known as long as the merge left a file for each path in conflict. In the rows that name
/// `a.txt` it is not: there each file counts that is not HEAD's, also those that the merge staged.
#[test]
fn an_abort_with_other_entries_at_a_path_in_conflict_ends_at_head() {
    enum ByGit {
        TheSame,
        Refuses,
        /// The file does not come back where the folder was.
        LeavesOut(&'static str),
    }
    use ByGit::{LeavesOut, Refuses, TheSame};
    let gone = |d: &Path, name: &str| std::fs::remove_file(d.join(name)).unwrap();
    type Make<'a> = &'a dyn Fn(&Path);
    let rows: [(&str, Make<'_>, &[&str], ByGit); 12] = [
        (
            "entries below a file",
            &|d| ["a.txt/x", "a.txt/y"].iter().for_each(|path| entry(d, path, "x\n")),
            &["a.txt/x", "a.txt/y"],
            Refuses,
        ),
        (
            "entries below a file that is gone",
            &|d| {
                entry(d, "a.txt/x", "x\n");
                gone(d, "a.txt")
            },
            &["a.txt/x"],
            TheSame,
        ),
        (
            "entries below a file that is a folder",
            &|d| {
                entry(d, "a.txt/x", "mine\n");
                folder_for(d, "a.txt", "x")
            },
            &["a.txt/x"],
            TheSame,
        ),
        (
            "in a folder that is a file in the index",
            &|d| {
                versions(d, "keep.txt/in");
                folder_for(d, "keep.txt", "in")
            },
            &["a.txt", "keep.txt/in"],
            LeavesOut("keep.txt"),
        ),
        ("in a folder that is a file on the disk, too", &|d| versions(d, "keep.txt/in"), &["a.txt"], TheSame),
        (
            "in the folder of a submodule in conflict",
            &|d| {
                commits(d, "sub");
                versions(d, "sub/in");
                write(d, "sub/in", "mine\n")
            },
            &["a.txt", "sub/in"],
            TheSame,
        ),
        ("a file that is gone", &|d| gone(d, "a.txt"), &[], TheSame),
        (
            "a file that HEAD does not have",
            &|d| {
                versions(d, "nobody.txt");
                write(d, "nobody.txt", "mine\n")
            },
            &["a.txt", "nobody.txt"],
            TheSame,
        ),
        ("the same, it is gone", &|d| versions(d, "nobody.txt"), &["a.txt"], TheSame),
        ("an ordinary entry as well", &|d| versions(d, "keep.txt"), &[], Refuses),
        (
            "an ordinary entry as well, the file is gone",
            &|d| {
                versions(d, "keep.txt");
                gone(d, "keep.txt")
            },
            &[],
            TheSame,
        ),
        (
            "an ordinary entry as well, staged",
            &|d| {
                entry(d, "keep.txt", "staged\n");
                versions(d, "keep.txt")
            },
            &["keep.txt"],
            Refuses,
        ),
    ];
    for (what, make, expected, by_git) in rows {
        let sb = Sandbox::new("abort_other_entries");
        let pair = stopped_merge(&sb, &[], |_| {});
        let staged =
            git_ok(&pair.git, &["diff", "--cached", "--name-only", "--no-renames", "--diff-filter=AMT", "HEAD"]);
        assert!(staged.lines().count() >= 2 && !staged.contains("a.txt"), "{what}: {staged}");
        let mut expected = expected.to_vec();
        if expected.contains(&"a.txt") {
            expected.extend(staged.lines());
            expected.sort_unstable();
        }
        pair.both(|d| {
            make(d);
            // (else Git takes each entry without the times of its file for a changed one)
            git_try(d, &["update-index", "-q", "--refresh"]);
        });
        let start = whole(&pair.native);
        assert_eq!(whole(&pair.git), start, "{what}: the start");
        let lost = count(&pair.native);
        assert_eq!(lost, expected, "{what}");
        if !lost.is_empty() {
            let error = abort_merge(&pair.native, &[]).expect_err(what).to_string();
            assert!(error.contains("more would be lost than you confirmed"), "{what}: {error}");
            assert_eq!(whole(&pair.native), start, "{what}: refused");
        }
        let said = abort_merge(&pair.native, &lost).unwrap_or_else(|error| panic!("{what}: {error:#}"));
        assert_eq!(said, Vec::<String>::new(), "{what}");
        assert_eq!(git_ok(&pair.native, &["status", "--porcelain"]), "", "{what}");
        assert_eq!(git_try(&pair.native, &["diff", "--quiet", "HEAD"]).code, 0, "{what}");
        let git = abort_by_git(&pair.git);
        match by_git {
            Refuses => {
                assert_eq!(git.code, 128, "{what}: {}", git.text());
                assert_eq!(whole(&pair.git), start, "{what}: refused by Git");
            }
            TheSame => {
                assert_eq!(git.code, 0, "{what}: {}", git.text());
                assert_whole(what, &pair);
            }
            LeavesOut(file) => {
                assert_eq!(git_ok(&pair.git, &["status", "--porcelain"]), format!(" D {file}\n"), "{what}");
                git_ok(&pair.git, &["checkout", "--", file]);
                assert_whole(what, &pair);
            }
        }
    }
}
