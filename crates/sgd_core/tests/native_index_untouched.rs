//! A read never writes the index. libgit2 2.0 made a status and a working-folder diff refresh the stat data of entries
//! they find unchanged and write the index "on a best-effort basis" unless told otherwise; the app writes the index only
//! under its own `index.lock`, and Git may hold that lock at the same moment, so a read must leave the file alone
//! (third_party/libgit2-sys/README.md, patch 7). Each test makes every entry's stat data stale (the files are rewritten
//! with the same content and a later time), then reads, and compares the index file's bytes and modification time.

mod common;

use common::Sandbox;
use sgd_core::{DiffKind, DiffRequest, Git};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

/// The index file's bytes and modification time.
fn snapshot(repo: &Path) -> (Vec<u8>, SystemTime) {
    let index = repo.join(".git").join("index");
    (std::fs::read(&index).unwrap(), std::fs::metadata(&index).unwrap().modified().unwrap())
}

/// A checkout of 40 files whose index entries no longer match the files' times (same content, written again later).
fn stale_checkout(sandbox: &Sandbox) -> PathBuf {
    let repo = sandbox.init("repo");
    for i in 0..40 {
        sandbox.write(&repo, &format!("folder{}/file{i}.txt", i % 4), &format!("line {i}\n"));
    }
    sandbox.commit(&repo, "files");
    // later times than the index's own, so no entry is racily clean and each one is "stat changed, content same"
    std::thread::sleep(Duration::from_millis(1100));
    for i in 0..40 {
        sandbox.write(&repo, &format!("folder{}/file{i}.txt", i % 4), &format!("line {i}\n"));
    }
    repo
}

#[test]
fn libgit2_status_and_diff_with_default_options_leave_the_index_alone() {
    let sandbox = Sandbox::new("index_untouched_libgit2");
    let repo = stale_checkout(&sandbox);
    let before = snapshot(&repo);
    let handle = git2::Repository::open(&repo).unwrap();
    assert_eq!(handle.statuses(None).unwrap().len(), 0);
    let mut options = git2::StatusOptions::new();
    options.include_untracked(true);
    assert_eq!(handle.statuses(Some(&mut options)).unwrap().len(), 0);
    assert_eq!(handle.diff_index_to_workdir(None, None).unwrap().deltas().len(), 0);
    {
        let head = handle.head().unwrap().peel_to_tree().unwrap();
        assert_eq!(handle.diff_tree_to_workdir_with_index(Some(&head), None).unwrap().deltas().len(), 0);
    }
    drop(handle);
    assert!(snapshot(&repo) == before, "a read with libgit2's default options wrote the index");
}

#[test]
fn the_engine_s_status_and_comparison_leave_the_index_alone() {
    let sandbox = Sandbox::new("index_untouched_engine");
    let repo = stale_checkout(&sandbox);
    // one real change, so the comparison has something to show
    sandbox.write(&repo, "folder0/file0.txt", "line 0 changed\n");
    let before = snapshot(&repo);
    let git = native();
    let location = git.open(&repo).unwrap();
    let status = git.status(&location).unwrap();
    assert!(format!("{status:?}").contains("file0.txt"), "{status:?}");
    let request = DiffRequest {
        directory: repo.clone(),
        path: "folder0/file0.txt".into(),
        old_path: None,
        kind: DiffKind::Worktree,
        commit: None,
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    };
    let lines = git.patch(&location, &request).unwrap();
    assert!(!lines.is_empty());
    // a second refresh, as F5 does
    git.status(&location).unwrap();
    assert!(snapshot(&repo) == before, "a read of the engine wrote the index");
}

/// The control: the same checkout, read with a refresh asked for, does get its index written. Without it the tests above
/// could pass on a checkout whose stat data happened to be current. (Unpatched libgit2 2.0 refreshes this way by default.)
#[test]
fn a_status_that_asks_for_a_refresh_writes_the_index_of_the_same_checkout() {
    let sandbox = Sandbox::new("index_untouched_control");
    let repo = stale_checkout(&sandbox);
    let before = snapshot(&repo);
    let handle = git2::Repository::open(&repo).unwrap();
    let mut options = git2::StatusOptions::new();
    options.update_index(true);
    assert_eq!(handle.statuses(Some(&mut options)).unwrap().len(), 0);
    drop(handle);
    assert!(snapshot(&repo) != before, "the refresh asked for did not write the index: the checkout is not stale");
}
