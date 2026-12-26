//! What a making of a worktree that was killed leaves, by Git and by the engine: how it is found, what it stops in the
//! repository, and how it is removed. The states are built by hand, in the order in which the files are written; the makings
//! that are really killed are in `native_kill.rs`.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::half_made::set_needed_quiet;
use sgd_core::native_write::{lock_owner, set_failpoint};
use sgd_core::{Cancel, Git, HalfMadeRefusal, half_made_refusal};
use std::path::{Path, PathBuf};
use std::time::Duration;
use support::*;

fn address(of: &Path) -> String {
    of.to_str().unwrap().replace('\\', "/")
}

/// `main` with a few files and `added` one commit ahead, and `origin`, a bare copy beside it.
fn repository(sb: &Sandbox) -> PathBuf {
    let dir = sb.path("repo");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "user.name", COMMITTER.0]);
    git_ok(&dir, &["config", "user.email", COMMITTER.1]);
    write(&dir, ".gitattributes", "crlf.txt text eol=crlf\n*.bin filter=lfs -text\n");
    write(&dir, ".gitignore", "*.log\n");
    write(&dir, "a.txt", "a\n");
    write(&dir, "sub/deep/long.txt", &"a long line\n".repeat(500));
    write(&dir, "crlf.txt", "one\r\ntwo\r\n");
    git_ok(&dir, &["add", "."]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
    git_ok(&dir, &["branch", "added"]);
    git_ok(&dir, &["branch", "side"]);
    let bare = sb.path("origin.git");
    git_ok(&dir, &["clone", "-q", "--bare", ".", &address(&bare)]);
    git_ok(&dir, &["remote", "add", "origin", &address(&bare)]);
    dir
}

/// The digest of "hello\n".
const HELLO: &str = "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum By {
    Git,
    /// An engine whose process is gone.
    Us,
}

/// The id of a process that has ended.
fn ended() -> u32 {
    let mut child = common::command().arg("--version").stdout(std::process::Stdio::null()).spawn().unwrap();
    child.wait().unwrap();
    child.id()
}

fn record(pid: u32, folder: &Path) -> String {
    format!(
        "sgd-owner 1\nhost {}\npid {pid}\nstart {}\nnonce {}\nfolder {}\nbranch refs/heads/added\n",
        lock_owner::host_name().unwrap(),
        lock_owner::process_start(pid).map_or("-".to_string(), |start| start.to_string()),
        "0123456789abcdef".repeat(2),
        address(folder)
    )
}

struct Half {
    admin: PathBuf,
    folder: PathBuf,
}

/// The first `whole` files of a making, and the next one empty when `cut` (Git makes a file and then writes it).
fn half(dir: &Path, by: By, whole: usize, cut: bool) -> Half {
    let (admin, folder) = (dir.join(".git/worktrees/added"), dir.with_file_name("added"));
    std::fs::create_dir_all(admin.join("refs")).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    if by == By::Us {
        std::fs::write(admin.join("sgd-making"), record(ended(), &folder)).unwrap();
    }
    std::fs::write(admin.join("locked"), "initializing\n").unwrap();
    let mut files = [
        (admin.join("gitdir"), format!("{}/.git\n", address(&folder))),
        (folder.join(".git"), format!("gitdir: {}\n", address(&admin))),
        (admin.join("commondir"), "../..\n".to_string()),
        (admin.join("HEAD"), "ref: refs/heads/added\n".to_string()),
    ];
    if by == By::Us {
        files.swap(0, 1);
    }
    for (file, text) in &files[..whole] {
        std::fs::write(file, text).unwrap();
    }
    if cut {
        std::fs::write(&files[whole].0, "").unwrap();
    }
    Half { admin, folder }
}

/// A whole worktree of `added` without its index: a checkout that was killed at its end.
fn checked_out(dir: &Path) -> Half {
    let folder = dir.with_file_name("added");
    git_ok(dir, &["worktree", "add", "-q", &address(&folder), "added"]);
    let admin = dir.join(".git/worktrees/added");
    std::fs::remove_file(admin.join("index")).unwrap();
    std::fs::write(admin.join("sgd-making"), record(ended(), &folder)).unwrap();
    std::fs::write(admin.join("locked"), "initializing\n").unwrap();
    Half { admin, folder }
}

/// Every name and byte below `dir`.
fn bytes(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(at) = folders.pop() {
        for entry in std::fs::read_dir(at).unwrap().map(Result::unwrap) {
            let (path, kind) = (entry.path(), entry.file_type().unwrap());
            let name = path.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/");
            if kind.is_symlink() {
                out.push(format!("{name} -> {}", std::fs::read_link(&path).unwrap().display()));
            } else if kind.is_dir() {
                out.push(format!("{name}/"));
                folders.push(path);
            } else {
                out.push(format!("{name}: {}", std::fs::read(&path).unwrap().escape_ascii()));
            }
        }
    }
    out.sort();
    out
}

fn set_aside_in(dir: &Path) -> Vec<PathBuf> {
    let found = std::fs::read_dir(dir.join(".git")).unwrap().map(|entry| entry.unwrap().path());
    found.filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("sgd-half-made-")).collect()
}

/// Removes it with what is lost now confirmed, and the word that nobody makes it.
fn remove(git: &Git, dir: &Path) -> anyhow::Result<Vec<String>> {
    let lost = git.lost_with_half_made_worktree(&location(dir), "added")?;
    git.remove_half_made_worktree(&location(dir), "added", &lost, true)
}

fn why(outcome: anyhow::Result<Vec<String>>) -> HalfMadeRefusal {
    let error = outcome.expect_err("it was removed");
    half_made_refusal(&error).unwrap_or_else(|| panic!("another error: {error:#}")).clone()
}

/// `run` is refused, and every byte is as it was.
fn refused(sb: &Sandbox, run: impl FnOnce() -> anyhow::Result<Vec<String>>) -> HalfMadeRefusal {
    let before = bytes(&sb.path(""));
    let why = why(run());
    let after = bytes(&sb.path(""));
    let more: Vec<_> = after.iter().filter(|line| !before.contains(line)).collect();
    let less: Vec<_> = before.iter().filter(|line| !after.contains(line)).collect();
    assert!(more.is_empty() && less.is_empty(), "{why:?}\nmore: {more:#?}\nless: {less:#?}");
    why
}

/// What the app does in a repository beside such a worktree. Git 2.56.1 ends `worktree list`, `branch -a`, `log --all`,
/// `fsck` and `gc` with an error where `commondir` is empty.
fn the_repository_works(git: &Git, dir: &Path) {
    let at = git.open(dir).unwrap();
    assert!(git.status(&at).unwrap().changes.is_empty());
    assert!(!git.worktrees(&at).unwrap().is_empty());
    assert!(git.branches(&at).unwrap().iter().any(|branch| branch.name == "main"));
    assert_eq!(git.history_page(&at, "main", 0, 10).unwrap().items.len(), 1);
    git.create_branch(&at, "new").unwrap();
    git.push(&at, "new", Some("origin"), None).unwrap();
    git.fetch(&at, &Cancel::new(), None).unwrap();
    assert_eq!(git_ok(dir, &["rev-parse", "refs/remotes/origin/new"]), git_ok(dir, &["rev-parse", "new"]));
    git.delete_branch(&at, "side").unwrap();
}

#[test]
fn what_is_left_at_each_step_is_found_and_removed() {
    set_needed_quiet(Some(Duration::ZERO));
    let mut failures = Vec::new();
    for by in [By::Git, By::Us] {
        for (whole, cut) in (0..=4).flat_map(|whole| [(whole, false), (whole, true)]) {
            // (HEAD is put in its place whole by both, and none of ours is ever there empty)
            if cut && (whole > 2 || by == By::Us) {
                continue;
            }
            let label = format!("{by:?}, {whole} files, the next one empty: {cut}");
            let run = || {
                let sb = Sandbox::new("half_made");
                let dir = repository(&sb);
                let Half { admin, folder } = half(&dir, by, whole, cut);
                let git = native();
                let stops_git = by == By::Git && whole == 2 && cut;
                assert_eq!(git_try(&dir, &["worktree", "list"]).ok(), !stops_git, "the premise");
                the_repository_works(&git, &dir);

                let is_known = by == By::Us || whole > 0;
                let found = git.half_made_worktrees(&location(&dir)).unwrap();
                assert_eq!(found.len(), 1, "{found:?}");
                assert_eq!(found[0].id, "added");
                assert_eq!(found[0].folder.is_some(), is_known, "{found:?}");
                assert_eq!(found[0].branch.is_some(), by == By::Us || whole == 4, "{found:?}");
                assert_eq!(found[0].is_abandoned, by == By::Us);
                let nothing = git.lost_with_half_made_worktree(&location(&dir), "added").unwrap();
                assert!(nothing.is_empty(), "{nothing:?}");
                if by == By::Git {
                    let at = location(&dir);
                    let outcome = refused(&sb, || git.remove_half_made_worktree(&at, "added", &[], false));
                    assert_eq!(outcome, HalfMadeRefusal::NotConfirmed);
                }
                let notes = git.remove_half_made_worktree(&location(&dir), "added", &[], by == By::Git).unwrap();
                assert_eq!(
                    notes.iter().any(|note| note.contains("branch 'added' was kept")),
                    found[0].branch.is_some()
                );
                assert_eq!(notes.iter().any(|note| note.contains("was not recorded")), !is_known, "{notes:?}");

                assert!(!admin.exists() && !dir.join(".git/worktrees").exists() && set_aside_in(&dir).is_empty());
                assert_eq!(folder.exists(), !is_known);
                assert_eq!(git.processes_started(), 0);
                // Git works in the repository again, and can make the worktree
                assert_eq!(git_ok(&dir, &["worktree", "list"]).lines().count(), 1);
                assert_eq!(git_ok(&dir, &["fsck"]), "");
                git_ok(&dir, &["gc", "-q"]);
                git_ok(&dir, &["branch", "-a"]);
                git_ok(&dir, &["worktree", "add", "-q", &address(&folder), "added"]);
            };
            if let Err(cause) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
                let text = cause.downcast_ref::<String>().cloned();
                let text = text.or_else(|| cause.downcast_ref::<&str>().map(|text| text.to_string()));
                failures.push(format!("{label}: {}", text.unwrap_or_default()));
            }
        }
    }
    assert!(failures.is_empty(), "{} cases failed:\n{}", failures.len(), failures.join("\n=====\n"));
}

/// The files count as the status counts them: with the line ends that the attributes ask for, and a file of Git LFS as its
/// pointer or its content. What is not complete, was changed or is new is named, ignored files too.
#[test]
fn only_what_is_not_the_commits_is_lost() {
    let sb = Sandbox::new("half_made_lost");
    let dir = repository(&sb);
    write(&dir, "large.bin", &format!("version https://git-lfs.github.com/spec/v1\noid sha256:{HELLO}\nsize 6\n"));
    git_ok(&dir, &["add", "."]);
    git_dated_ok(&dir, T0 + 1, &["commit", "-q", "-m", "large"]);
    git_ok(&dir, &["branch", "-f", "added"]);
    let Half { folder, admin } = checked_out(&dir);
    let (git, at) = (native(), location(&dir));
    let lost = || git.lost_with_half_made_worktree(&at, "added").unwrap();
    assert_eq!(std::fs::read(folder.join("crlf.txt")).unwrap(), b"one\r\ntwo\r\n", "the premise");
    assert_eq!(lost(), Vec::<String>::new(), "a pointer");
    let store = dir.join(".git/lfs/objects").join(&HELLO[..2]).join(&HELLO[2..4]);
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join(HELLO), "hello\n").unwrap();
    write(&folder, "large.bin", "hello\n");
    assert_eq!(lost(), Vec::<String>::new(), "its content");
    std::fs::remove_file(folder.join("a.txt")).unwrap();
    assert_eq!(lost(), Vec::<String>::new(), "a file that was not written yet");

    write(&folder, "sub/deep/long.txt", "a long line\na lo");
    write(&folder, "new.txt", "new\n");
    write(&folder, "sub/ignored.log", "new\n");
    let mut named = lost();
    named.sort();
    assert_eq!(named, ["new.txt", "sub/deep/long.txt", "sub/ignored.log"]);
    let some = ["new.txt".to_string(), "sub/deep/long.txt".to_string()];
    let more = refused(&sb, || git.remove_half_made_worktree(&at, "added", &some, false));
    assert_eq!(more, HalfMadeRefusal::MoreLost(vec!["sub/ignored.log".into()]));
    git.remove_half_made_worktree(&at, "added", &named, false).unwrap();
    assert!(!folder.exists() && !admin.exists() && set_aside_in(&dir).is_empty());

    // killed while `.git` was written, which has another name until it is whole
    let Half { folder, .. } = half(&dir, By::Us, 0, false);
    write(&folder, ".git.sgd-4711-3", "gitdir: ");
    assert_eq!(lost(), Vec::<String>::new());
    git.remove_half_made_worktree(&at, "added", &[], false).unwrap();
    assert!(!folder.exists());

    // no HEAD: no checkout had begun, so every file is somebody's
    let Half { folder, .. } = half(&dir, By::Us, 3, false);
    write(&folder, "a.txt", "a\n");
    assert_eq!(lost(), ["a.txt"]);
}

/// Runs the removal while `meanwhile` runs at the step.
fn remove_while(dir: &Path, step: &'static str, mut meanwhile: impl FnMut() + 'static) -> anyhow::Result<Vec<String>> {
    let hit = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = hit.clone();
    set_failpoint(Some(Box::new(move |now| {
        if now == step {
            seen.set(true);
            meanwhile();
        }
        None
    })));
    let outcome = native().remove_half_made_worktree(&location(dir), "added", &[], false);
    set_failpoint(None);
    assert!(hit.get(), "{step}: the step was not reached");
    outcome
}

#[test]
fn what_changes_during_the_removal_is_kept() {
    // written on through an open file, where the folder is by then
    let sb = Sandbox::new("half_made_edit");
    let dir = repository(&sb);
    let Half { folder, .. } = checked_out(&dir);
    let before = bytes(&dir);
    let at = dir.clone();
    let outcome = remove_while(&dir, "half-made:count", move || write(&set_aside_in(&at)[0], "a.txt", "EDIT\n"));
    assert_eq!(why(outcome), HalfMadeRefusal::MoreLost(vec!["a.txt".into()]));
    assert_eq!(std::fs::read_to_string(folder.join("a.txt")).unwrap(), "EDIT\n");
    assert_eq!(bytes(&dir), before);

    // saved at the old path: it stays there, and the rest goes
    std::fs::write(folder.join("a.txt"), "a\n").unwrap();
    let old = folder.clone();
    let notes = remove_while(&dir, "half-made:count", move || write(&old, "a.txt", "EDIT\n")).unwrap();
    assert!(notes.iter().any(|note| note.contains("again meanwhile")), "{notes:?}");
    assert_eq!(bytes(&folder), ["a.txt: EDIT\\n"]);
    assert!(set_aside_in(&dir).is_empty() && !dir.join(".git/worktrees").exists());

    // both: nothing is deleted, the answer says where the folder is, and the next removal puts it back first
    std::fs::remove_dir_all(&folder).unwrap();
    let Half { admin, .. } = checked_out(&dir);
    let (at, old) = (dir.clone(), folder.clone());
    let outcome = remove_while(&dir, "half-made:count", move || {
        write(&set_aside_in(&at)[0], "a.txt", "OPEN\n");
        write(&old, "a.txt", "SAVED\n");
    });
    let error = format!("{:#}", outcome.unwrap_err());
    let aside = set_aside_in(&dir);
    assert!(aside.len() == 1 && error.contains(aside[0].file_name().unwrap().to_str().unwrap()), "{error}");
    assert!(error.contains("a.txt") && !error.ends_with("Nothing was changed."), "{error}");
    assert_eq!(std::fs::read_to_string(aside[0].join("a.txt")).unwrap(), "OPEN\n");
    assert_eq!(bytes(&folder), ["a.txt: SAVED\\n"]);
    assert!(admin.exists());
    assert_eq!(native().lost_with_half_made_worktree(&location(&dir), "added").unwrap(), ["a.txt"]);
    let again = remove(&native(), &dir).unwrap_err();
    assert!(format!("{again:#}").contains("Move away what is there"), "{again:#}");
    std::fs::rename(&folder, sb.path("mine")).unwrap();
    remove(&native(), &dir).unwrap();
    assert!(!folder.exists() && set_aside_in(&dir).is_empty() && !admin.exists());
}

/// Each step that fails takes everything back; a stop at it leaves what the next removal finishes.
#[test]
fn a_step_that_fails_changes_nothing_and_a_stop_can_be_finished() {
    for step in ["lock", "aside", "count", "registration"] {
        for stops in [false, true] {
            let sb = Sandbox::new("half_made_steps");
            let dir = repository(&sb);
            let Half { admin, folder } = checked_out(&dir);
            write(&folder, "mine.txt", "mine\n");
            let before = bytes(&sb.path(""));
            let (at, name, mine) = (location(&dir), format!("half-made:{step}"), ["mine.txt".to_string()]);
            set_failpoint(Some(Box::new(move |now| (now == name).then_some(stops))));
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                native().remove_half_made_worktree(&at, "added", &mine, false)
            }));
            set_failpoint(None);
            if stops {
                assert!(outcome.is_err(), "{step}: it did not stop");
                assert!(admin.exists(), "{step}");
                assert_eq!(folder.exists(), matches!(step, "lock" | "aside"), "{step}");
                let found = native().half_made_worktrees(&at).unwrap();
                assert_eq!(found[0].folder.as_deref().map(address), Some(address(&folder)), "{step}");
                assert_eq!(native().lost_with_half_made_worktree(&at, "added").unwrap(), mine, "{step}");
                let refused = why(native().remove_half_made_worktree(&at, "added", &[], false));
                assert_eq!(refused, HalfMadeRefusal::MoreLost(mine.to_vec()), "{step}");
                assert!(folder.join("mine.txt").exists(), "{step}: not put back");
            } else {
                assert!(outcome.unwrap().is_err(), "{step}");
                assert_eq!(bytes(&sb.path("")), before, "{step}");
            }
            native().remove_half_made_worktree(&at, "added", &mine, false).unwrap();
            assert!(!admin.exists() && !folder.exists() && set_aside_in(&dir).is_empty(), "{step}");
        }
    }
}

/// A folder that is not this worktree's stays, whatever the registration says; only the registration goes.
#[test]
fn a_folder_that_is_somebody_elses_stays() {
    type Make = fn(&Path, &Path);
    let cases: [(&str, Make); 5] = [
        ("its .git leads elsewhere", |folder, dir| {
            std::fs::write(folder.join(".git"), format!("gitdir: {}\n", address(&dir.join(".git")))).unwrap()
        }),
        ("a repository of its own", |folder, _| {
            std::fs::remove_file(folder.join(".git")).unwrap();
            git_ok(folder, &["init", "-q"]);
        }),
        ("files and no .git", |folder, _| {
            std::fs::remove_file(folder.join(".git")).unwrap();
            write(folder, "mine.txt", "mine\n");
        }),
        ("a file", |folder, _| {
            std::fs::remove_dir_all(folder).unwrap();
            std::fs::write(folder, "mine\n").unwrap();
        }),
        #[cfg(unix)]
        ("a link", |folder, _| {
            let real = folder.with_file_name("real");
            std::fs::rename(folder, &real).unwrap();
            std::os::unix::fs::symlink(&real, folder).unwrap();
        }),
        #[cfg(not(unix))]
        ("another file", |folder, _| {
            std::fs::remove_dir_all(folder).unwrap();
            std::fs::write(folder, "").unwrap();
        }),
    ];
    for (label, make) in cases {
        let sb = Sandbox::new("half_made_foreign");
        let dir = repository(&sb);
        let Half { admin, folder } = half(&dir, By::Us, 4, false);
        make(&folder, &dir);
        let others = |sb: &Sandbox| {
            bytes(&sb.path("")).into_iter().filter(|line| !line.starts_with("repo/")).collect::<Vec<_>>()
        };
        let before = others(&sb);
        assert!(native().lost_with_half_made_worktree(&location(&dir), "added").unwrap().is_empty(), "{label}");
        let notes = remove(&native(), &dir).unwrap();
        assert!(notes.iter().any(|note| note.contains("was left as it is")), "{label}: {notes:?}");
        assert_eq!(others(&sb), before, "{label}");
        assert!(!admin.exists(), "{label}");
    }
}

#[test]
fn a_worktree_that_is_being_made_or_is_whole_is_not_touched() {
    let sb = Sandbox::new("half_made_who");
    let dir = repository(&sb);
    let (git, at) = (native(), location(&dir));
    let nothing: &[String] = &[];
    let ask = |id: &str| refused(&sb, || git.remove_half_made_worktree(&at, id, nothing, true));
    for id in ["added", "", "..", "../..", "a/b", "."] {
        assert_eq!(ask(id), HalfMadeRefusal::Gone, "{id:?}");
    }

    // a process that lives
    let Half { admin, folder } = half(&dir, By::Us, 2, false);
    let mut child = common::command()
        .current_dir(&dir)
        .args(["cat-file", "--batch"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::fs::write(admin.join("sgd-making"), record(child.id(), &folder)).unwrap();
    assert_eq!(ask("added"), HalfMadeRefusal::BeingMade);
    assert!(git.half_made_worktrees(&at).unwrap().is_empty());
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(git.half_made_worktrees(&at).unwrap().len(), 1);

    // nobody knows who: not before nothing has changed for ten minutes, by a clock that can be another computer's
    let elsewhere = record(1, &folder).replacen("host ", "host another-", 1);
    std::fs::write(admin.join("sgd-making"), elsewhere).unwrap();
    assert_eq!(ask("added"), HalfMadeRefusal::ChangedJustNow);
    assert!(git.half_made_worktrees(&at).unwrap().is_empty());
    #[cfg(unix)]
    {
        let set = |path: &Path, ago: i64| {
            let now = std::time::SystemTime::now();
            let time = match ago < 0 {
                true => now + Duration::from_secs(ago.unsigned_abs()),
                false => now - Duration::from_secs(ago as u64),
            };
            std::fs::File::open(path).unwrap().set_modified(time).unwrap();
        };
        let all = [admin.join("sgd-making"), admin.join("locked"), admin.join("gitdir"), admin.join("refs")];
        let all = || all.iter().chain([&folder]);
        for path in all().chain([&folder.join(".git")]) {
            set(path, 700);
        }
        for path in all().chain([&folder.join(".git")]) {
            for ago in [500, -3600] {
                set(path, ago);
                assert_eq!(ask("added"), HalfMadeRefusal::ChangedJustNow, "{} {ago}", path.display());
            }
            set(path, 700);
        }
        assert_eq!(git.half_made_worktrees(&at).unwrap().len(), 1);
        let unasked = refused(&sb, || git.remove_half_made_worktree(&at, "added", nothing, false));
        assert_eq!(unasked, HalfMadeRefusal::NotConfirmed);
        git.remove_half_made_worktree(&at, "added", nothing, true).unwrap();
        assert!(!folder.exists());
    }

    // a whole one that a person has locked with the same word
    let sb = Sandbox::new("half_made_whole");
    let dir = repository(&sb);
    let at = location(&dir);
    let folder = sb.path("added");
    git_ok(&dir, &["worktree", "add", "-q", &address(&folder), "added"]);
    git_ok(&dir, &["worktree", "lock", "--reason", "initializing", &address(&folder)]);
    assert!(git.half_made_worktrees(&at).unwrap().is_empty());
    let whole = refused(&sb, || git.remove_half_made_worktree(&at, "added", nothing, true));
    assert_eq!(whole, HalfMadeRefusal::Finished);
}

/// The making leaves its record while it runs, and none afterwards. A refresh beside it does not take it for a stopped one.
#[test]
fn a_making_by_this_process_is_not_half_made() {
    let sb = Sandbox::new("half_made_own");
    let dir = repository(&sb);
    let (at, folder) = (location(&dir), sb.path("added"));
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (note, place) = (seen.clone(), at.clone());
    set_failpoint(Some(Box::new(move |step| {
        if step.starts_with("add:") {
            let admin = place.common_directory.join("worktrees/added");
            let git = native();
            // (a refresh runs on another thread, and the hook of this one cannot be called while it runs)
            let look = || git.half_made_worktrees(&place).unwrap().len();
            let found = std::thread::scope(|scope| scope.spawn(look).join().unwrap());
            note.borrow_mut().push((
                step.to_string(),
                admin.join("sgd-making").exists() && admin.join("locked").exists(),
                found,
            ));
        }
        None
    })));
    let made = native().add_worktree(&at, &folder, "added", None, None, &Cancel::new());
    set_failpoint(None);
    made.unwrap();
    let seen = seen.borrow();
    assert!(seen.len() >= 2 && seen.iter().all(|(_, record, found)| *record && *found == 0), "{seen:?}");
    assert!(!dir.join(".git/worktrees/added/sgd-making").exists());

    // a record that stayed beside a finished worktree says nothing
    std::fs::write(dir.join(".git/worktrees/added/sgd-making"), record(ended(), &folder)).unwrap();
    assert!(native().half_made_worktrees(&at).unwrap().is_empty());
    assert_eq!(why(remove(&native(), &dir)), HalfMadeRefusal::Gone);
    let row = native().worktrees(&at).unwrap().remove(1);
    native().remove_worktree(&at, &row).unwrap();
    assert!(!folder.exists() && !dir.join(".git/worktrees").exists());
}

/// Where the branch in use is not known because of such a worktree, the message names the way that works: `git worktree
/// prune` does not take one that is locked.
#[test]
fn a_refusal_because_of_a_half_made_worktree_names_its_removal() {
    let sb = Sandbox::new("half_made_message");
    let dir = repository(&sb);
    let Half { admin, .. } = half(&dir, By::Us, 3, false);
    std::fs::write(admin.join("HEAD"), "").unwrap();
    let error = format!("{:#}", native().delete_branch(&location(&dir), "side").unwrap_err());
    assert!(error.contains("Creating it was interrupted") && !error.contains("prune"), "{error}");
    remove(&native(), &dir).unwrap();
    native().delete_branch(&location(&dir), "side").unwrap();
}
