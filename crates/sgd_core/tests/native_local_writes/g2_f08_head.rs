//! G2 finding 8: HEAD is locked and checked before the files change; a switch that cannot finish says so.

use super::g2_common::*;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::switch_branch;

#[test]
fn a_held_head_lock_stops_the_switch_before_any_file_changes() {
    let sb = Sandbox::new("g2_f08_lock");
    let pair = Pair::new(&sb);
    std::fs::write(git_dir(&pair.native).join("HEAD.lock"), "").unwrap();
    let before = snapshot(&pair.native);
    let error = switch_branch(&native(), &pair.location(), "other", &Cancel::new()).expect_err("must not switch");
    assert!(is_lock(&error), "{error}");
    assert!(!pair.native.join("c.txt").exists(), "no file of the other branch may be written");
    assert_eq!(snapshot(&pair.native), before);
    assert!(git_dir(&pair.native).join("HEAD.lock").exists(), "someone else's lock is left alone");
    assert_eq!(read(&git_dir(&pair.native), "HEAD").trim(), "ref: refs/heads/main");
}

#[test]
fn the_identity_file_cannot_be_the_reason_for_a_half_switch() {
    // after a successful switch no helper files stay behind in the repository
    let sb = Sandbox::new("g2_f08_residue");
    let pair = Pair::new(&sb);
    switch_branch(&native(), &pair.location(), "other", &Cancel::new()).unwrap();
    assert_eq!(lock_files(&pair.native), Vec::<String>::new());
}

#[cfg(windows)]
#[test]
fn a_checkout_that_stops_halfway_is_reported_as_partial_and_a_retry_finishes_it() {
    use std::os::windows::fs::OpenOptionsExt;
    let sb = Sandbox::new("g2_f08_partial");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    // on `withz` z.txt is tracked (z1) and `edit` replaces it (z2): hold it open without sharing
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "withz", "main"]);
        write(d, "z.txt", "z1\n");
        git_ok(d, &["add", "z.txt"]);
        git_dated_ok(d, T0 + 250, &["commit", "-q", "-m", "z"]);
    });
    // now: on withz (a.txt = a, z.txt = z1); switch to edit (a.txt = a2, z.txt = z2); z.txt is held open
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(pair.native.join("z.txt")).unwrap();
    let before_head = read(&git_dir(&pair.native), "HEAD");
    let error = switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect_err("z.txt is held");
    assert!(is_partial(&error) || git_error_code_is_conflict(&error), "{error}");
    assert_eq!(read(&git_dir(&pair.native), "HEAD"), before_head, "HEAD must not move on a failed checkout");
    drop(held);
    switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect("the retry finishes the switch");
    git_ok(&pair.git, &["switch", "-q", "edit"]);
    assert_same("retry after a partial checkout", &pair);
}

#[cfg(windows)]
fn git_error_code_is_conflict(error: &anyhow::Error) -> bool {
    error.downcast_ref::<sgd_core::GitError>().is_some_and(|e| e.exit_code == 1)
}
