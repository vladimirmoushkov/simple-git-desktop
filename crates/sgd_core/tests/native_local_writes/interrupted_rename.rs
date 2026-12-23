//! A rename of `x` to `x/y` that died, and what has happened to the two names since. Finishing it never deletes the only
//! name or the only reflog that holds something: it refuses and changes nothing, or keeps what it cannot place.

use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{
    InterruptedRename, finish_interrupted_rename, interrupted_rename, rename_branch, set_failpoint,
};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

const MESSAGE: &str = "Branch: renamed refs/heads/x to refs/heads/x/y";

/// Both copies on `x`, one commit after `main`; in ours the rename to `x/y` died at `step`.
fn died(name: &str, step: &'static str) -> (Sandbox, Pair) {
    let sb = Sandbox::new(name);
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_dated_ok(d, T0 + 300, &["switch", "-q", "-c", "x"]);
        git_dated_ok(d, T0 + 310, &["commit", "-q", "--allow-empty", "-m", "only on x"]);
        git_ok(d, &["config", "branch.x.note", "kept"]);
    });
    git_ok(&pair.git, &["branch", "-m", "x", "x/y"]);
    let location = pair.location();
    set_failpoint(Some(Box::new(move |at| (at == step).then_some(true))));
    let outcome = catch_unwind(AssertUnwindSafe(|| rename_branch(&native(), &location, "x", "x/y", &Cancel::new())));
    set_failpoint(None);
    assert!(outcome.is_err(), "the rename did not die at {step}");
    assert!(lock_files(&pair.native).is_empty());
    (sb, pair)
}

fn found(pair: &Pair, what: &str) -> InterruptedRename {
    interrupted_rename(&pair.location())
        .unwrap()
        .unwrap_or_else(|| panic!("{what}: the interrupted rename is not found"))
}

fn log(d: &Path, branch: &str) -> String {
    String::from_utf8(std::fs::read(git_dir(d).join("logs/refs/heads").join(branch)).unwrap()).unwrap()
}

/// The reflog that the dead rename kept in a file of its own.
fn kept(d: &Path) -> Option<String> {
    let name = git_files(d).into_iter().find(|name| name.starts_with("logs/sgd-reflog-"))?;
    Some(std::fs::read_to_string(git_dir(d).join(name)).unwrap())
}

/// One of the two names was made again at another commit: the temporary name is the only one that holds the commit of `x`.
#[test]
fn an_interrupted_rename_is_not_finished_over_a_branch_at_another_commit() {
    for again in ["x", "x/y"] {
        let (_sb, pair) = died("rename_other_commit", "rename:new-ref");
        let d = &pair.native;
        git_ok(d, &["branch", again, "main"]);
        let found = found(&pair, again);
        let other = branch_id(d, again).unwrap();
        assert_ne!(found.tip, other);
        let before = (snapshot(d), kept(d));
        let outcome = finish_interrupted_rename(&native(), &pair.location(), &found, &Cancel::new());
        assert_eq!((snapshot(d), kept(d)), before, "{again}: something changed ({:?})", outcome.is_ok());
        let error = format!("{:#}", outcome.err().unwrap_or_else(|| panic!("{again}: it was finished")));
        for part in [&format!("'{again}'"), &other, &found.temporary, &found.tip, "nothing was changed"] {
            assert!(error.contains(part), "{again}: no {part} in: {error}");
        }
    }
}

/// `x/y` was made by the dead rename and has moved and come back since: the reflog is the old one and then those lines.
#[test]
fn finishing_a_rename_keeps_the_newer_lines_of_the_new_names_reflog() {
    let (_sb, pair) = died("rename_newer_lines", "rename:new-ref");
    let d = &pair.native;
    let found = found(&pair, "newer lines");
    let set = |to: &str, message: &str| {
        git_ok(d, &["update-ref", "--create-reflog", "-m", message, "refs/heads/x/y", to]);
    };
    set(&found.tip, MESSAGE);
    set("main", "there");
    set(&found.tip, "and back");
    let whole = kept(d).unwrap();
    let newer: String = log(d, "x/y").split_inclusive('\n').skip(1).collect();
    assert_eq!(newer.lines().count(), 2);
    finish_interrupted_rename(&native(), &pair.location(), &found, &Cancel::new()).unwrap();
    assert_eq!(log(d, "x/y"), format!("{whole}{newer}"));
    assert_eq!(kept(d), None);
    assert!(interrupted_rename(&pair.location()).unwrap().is_none());
}

/// Somebody made `x/y` from the temporary name: its reflog is theirs. The one of `x` stays in its file, and is named.
#[test]
fn finishing_a_rename_does_not_replace_the_reflog_of_a_branch_somebody_made() {
    let (_sb, pair) = died("rename_foreign_log", "rename:new-ref");
    let d = &pair.native;
    let found = found(&pair, "made by hand");
    git_ok(d, &["branch", "x/y", &found.tip]);
    let (theirs, whole) = (log(d, "x/y"), kept(d));
    let notes = finish_interrupted_rename(&native(), &pair.location(), &found, &Cancel::new()).unwrap();
    assert_eq!((log(d, "x/y"), kept(d)), (theirs, whole));
    assert!(format!("{notes:?}").contains("sgd-reflog-"), "{notes:?}");
    assert_eq!(read(&git_dir(d), "HEAD"), "ref: refs/heads/x/y\n");
}

/// The rename died while it put `x` back: the ref is there, and its reflog is still in the file.
#[test]
fn cleaning_up_puts_the_reflog_of_the_old_name_back() {
    let (_sb, pair) = died("rename_put_back", "rename:old-ref");
    let d = &pair.native;
    let found = found(&pair, "put back");
    assert!(!found.old_is_gone);
    let whole = log(d, "x");
    let line = kept(d).unwrap().lines().last().unwrap().to_string();
    std::fs::write(git_dir(d).join("logs/refs/heads/x"), format!("{line}\n")).unwrap();
    finish_interrupted_rename(&native(), &pair.location(), &found, &Cancel::new()).unwrap();
    assert_eq!(log(d, "x"), whole);
    assert_eq!(kept(d), None);
}

/// Wherever it dies after the old name went, it is found, and finishing it gives what Git's rename gives.
#[test]
fn a_rename_that_dies_after_the_new_name_is_made_is_found_and_finished() {
    for step in ["rename:install-log", "rename:config", "rename:head"] {
        let (_sb, pair) = died("rename_late", step);
        let found = found(&pair, step);
        assert!(found.old_is_gone && found.new_exists, "{step}: {found:?}");
        finish_interrupted_rename(&native(), &pair.location(), &found, &Cancel::new()).unwrap();
        assert_same(step, &pair);
        assert_eq!(kept(&pair.native), None, "{step}");
        for file in ["logs/refs/heads/x/y", "logs/HEAD"] {
            let messages = |d: &Path| -> Vec<String> {
                let text = std::fs::read_to_string(git_dir(d).join(file)).unwrap();
                text.lines().map(|line| line.split_once('\t').unwrap().1.to_string()).collect()
            };
            assert_eq!(messages(&pair.native), messages(&pair.git), "{step}: {file}");
        }
        assert!(interrupted_rename(&pair.location()).unwrap().is_none(), "{step}");
    }
}

/// A lock that is not the dead rename's stops it before the first change, whichever of the needed ones it is.
#[test]
fn an_interrupted_rename_is_not_begun_while_another_program_holds_a_lock() {
    for held in ["HEAD.lock", "config.lock", "packed-refs.lock", "refs/heads/x/y.lock", "worktrees/w/HEAD.lock"] {
        let (sb, pair) = died("rename_foreign_lock", "rename:new-ref");
        let (d, folder) = (&pair.native, git_dir(&pair.native));
        let found = found(&pair, held);
        // (a second worktree on the old name)
        let other = sb.path("w");
        git_ok(d, &["worktree", "add", "-q", "--detach", other.to_str().unwrap(), "main"]);
        std::fs::write(folder.join("worktrees/w/HEAD"), "ref: refs/heads/x\n").unwrap();
        let lock = folder.join(held);
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        std::fs::write(&lock, "theirs").unwrap();
        // newer than the temporary name, so nobody takes it for the dead rename's
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        std::fs::OpenOptions::new().write(true).open(&lock).unwrap().set_modified(later).unwrap();
        let state = || (snapshot(d), kept(d), std::fs::read(folder.join("worktrees/w/HEAD")).unwrap());
        let before = state();
        let outcome = finish_interrupted_rename(&native(), &pair.location(), &found, &Cancel::new());
        assert_eq!(state(), before, "{held}: something changed");
        assert_eq!(std::fs::read(&lock).unwrap(), b"theirs", "{held}");
        let error = format!("{:#}", outcome.expect_err(held));
        assert!(error.contains(held.rsplit('/').next().unwrap()), "{held}: {error}");
        // the lock is gone: it is finished, in both worktrees
        std::fs::remove_file(&lock).unwrap();
        finish_interrupted_rename(&native(), &pair.location(), &found, &Cancel::new()).unwrap();
        for head in ["HEAD", "worktrees/w/HEAD"] {
            assert_eq!(read(&folder, head), "ref: refs/heads/x/y\n", "{held}: {head}");
        }
        assert!(lock_files(d).is_empty(), "{held}: {:?}", lock_files(d));
    }
}

/// The dead rename's own lock in the folder of a worktree whose name is not UTF-8 is found and removed.
#[cfg(target_os = "linux")]
#[test]
fn a_stale_lock_of_a_worktree_whose_name_is_not_utf8_is_removed() {
    use std::os::unix::ffi::OsStrExt;
    let (sb, pair) = died("rename_odd_worktree", "rename:new-ref");
    let (d, folder) = (&pair.native, git_dir(&pair.native));
    let other = sb.path("w");
    git_ok(d, &["worktree", "add", "-q", "--detach", other.to_str().unwrap(), "main"]);
    let odd = folder.join("worktrees").join(std::ffi::OsStr::from_bytes(b"w\xe9"));
    std::fs::rename(folder.join("worktrees/w"), &odd).unwrap();
    std::fs::write(other.join(".git"), [b"gitdir: ", odd.as_os_str().as_bytes(), b"\n"].concat()).unwrap();
    std::fs::write(odd.join("HEAD"), "ref: refs/heads/x\n").unwrap();
    std::fs::write(odd.join("HEAD.lock"), "").unwrap();
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
    std::fs::OpenOptions::new().write(true).open(odd.join("HEAD.lock")).unwrap().set_modified(long_ago).unwrap();
    let found = found(&pair, "odd worktree");
    finish_interrupted_rename(&native(), &pair.location(), &found, &Cancel::new()).unwrap();
    assert!(!odd.join("HEAD.lock").exists());
    assert_eq!(std::fs::read(odd.join("HEAD")).unwrap(), b"ref: refs/heads/x/y\n");
}
