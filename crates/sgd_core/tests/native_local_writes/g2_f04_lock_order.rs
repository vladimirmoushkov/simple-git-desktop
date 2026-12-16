//! G2 finding 4: the index is read after `index.lock` is taken, never before.
//!
//! A terminal's `git add` that finishes between a write's first look at the index and its lock must be part of what the
//! write edits. The test hook runs exactly in that window.

use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::index_txn::set_before_lock_hook;
use sgd_core::native_write::{CommitRequest, commit, switch_branch};

struct ClearHook;

impl Drop for ClearHook {
    fn drop(&mut self) {
        set_before_lock_hook(None);
    }
}

/// Runs `git add <file>` in `dir` once, in the window before the next index lock.
fn stage_in_the_window(dir: &std::path::Path, file: &'static str) -> ClearHook {
    let dir = dir.to_path_buf();
    set_before_lock_hook(Some(Box::new(move || {
        git_ok(&dir, &["add", file]);
    })));
    ClearHook
}

#[test]
fn a_git_add_that_finishes_before_the_lock_is_part_of_the_commit() {
    let sb = Sandbox::new("g2_f04_commit");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, "x.txt", "x\n");
        write(d, "y.txt", "y\n");
        git_ok(d, &["add", "x.txt"]);
    });
    // Git's own result for the same sequence: x.txt staged, then y.txt staged, then the commit.
    git_ok(&pair.git, &["add", "y.txt"]);
    git_dated_ok(&pair.git, T0 + 500, &["commit", "-q", "-m", "both"]);

    let _hook = stage_in_the_window(&pair.native, "y.txt");
    let request = CommitRequest { message: "both".into(), default_identity: None };
    commit(&native_dated(T0 + 500), &pair.location(), &request, &Cancel::new()).expect("commit");
    drop(_hook);

    let tree = |d: &std::path::Path| git_ok(d, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert_eq!(tree(&pair.native), tree(&pair.git), "the commit must contain the file staged in the window");
    assert!(tree(&pair.native).contains("y.txt"));
    assert_eq!(
        git_ok(&pair.native, &["status", "--porcelain=v1"]),
        "",
        "the staged file must not be undone by the write"
    );
    assert_same("commit after a concurrent git add", &pair);
}

#[test]
fn a_git_add_that_finishes_before_the_lock_survives_a_switch() {
    let sb = Sandbox::new("g2_f04_switch");
    let pair = Pair::new(&sb);
    pair.both(|d| write(d, "z.txt", "z\n"));
    // z.txt is untracked everywhere; Git stages it, the switch to `other` carries the staged file along
    git_ok(&pair.git, &["add", "z.txt"]);
    git_ok(&pair.git, &["switch", "-q", "other"]);

    let _hook = stage_in_the_window(&pair.native, "z.txt");
    switch_branch(&native(), &pair.location(), "other", &Cancel::new()).expect("switch");
    drop(_hook);
    assert!(git_ok(&pair.native, &["ls-files", "-s"]).contains("z.txt"), "the staged file must still be staged");
    assert_same("switch after a concurrent git add", &pair);
}
