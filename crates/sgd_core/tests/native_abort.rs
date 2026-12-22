//! Abort: `git cherry-pick --abort` and `git merge --abort` against the engine, on two copies that Git itself brought into
//! the same state. What is stopped halfway can be asked for again, and nothing is lost on the way.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::set_failpoint;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use support::*;

const STATE: [&str; 11] = [
    "ORIG_HEAD",
    "MERGE_HEAD",
    "MERGE_MODE",
    "MERGE_MSG",
    "MERGE_RR",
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

/// What was changed between the two tries is somebody's work: the second one refuses, in Git's words, and keeps it.
#[test]
fn an_abort_run_again_keeps_what_was_changed_in_between() {
    type Change = fn(&Path);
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
fn an_abort_of_a_pick_leaves_submodules_as_git_does() {
    std::fs::write(&environment().global, "[protocol \"file\"]\n\tallow = always\n").unwrap();
    let mut wrong = Vec::new();
    for case in [
        "moved",
        "moved and staged",
        "moved, staged and moved again",
        "conflict",
        "conflict, moved to theirs",
        "conflict, resolved to theirs",
        "added, not checked out",
        "added, checked out",
    ] {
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
                assert_eq!(git_dated_try(d, T0 + 30, &["cherry-pick", "theirs"]).code, 1);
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
            assert_eq!(git_dated_try(d, T0 + 30, &["cherry-pick", "side"]).code, 1);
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
        let by_git = git_dated_try(&pair.git, T0 + 40, &["cherry-pick", "--abort"]);
        assert_eq!(by_git.code, 0, "{case}: {}", by_git.text());
        match abort_pick(&pair.native) {
            Err(error) => wrong.push(format!("{case}: {error:#}\n   changed: {}", whole(&pair.native) != start)),
            Ok(()) if whole(&pair.git) != whole(&pair.native) => {
                wrong.push(format!("{case}: git\n{}\nnative\n{}", whole(&pair.git), whole(&pair.native)));
            }
            Ok(()) => {}
        }
    }
    assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong.join("\n"));
}
