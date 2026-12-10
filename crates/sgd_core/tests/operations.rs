//! Local writes through the operation entry points. Port of the local tests of `OperationTests.cs`.
//!
//! Left out, with the reasons:
//! - `Progress_lines_are_parsed`: `GitProgressParser` is ported with the process runner's progress (transport module).
//! - `Cancelling_a_fetch_while_receiving_...`, `Cancelling_a_push_while_writing_...`,
//!   `Remote_rewrite_keeps_its_lease_and_can_be_cancelled_while_writing`,
//!   `A_cancellation_during_local_reference_updates_is_ignored_and_the_fetch_completes`,
//!   `Cancelling_a_clone_removes_the_new_directory`: fetch, push and clone are the transport module's, and the first
//!   three need the Throttle helper.
//!   (The lease of the rewrite test is covered by `prepare_remote_rewrite_records_the_lease_and_limits_the_difference`
//!   in `writes.rs`.)

mod common;

use common::{Sandbox, run};
use sgd_core::Cancel;

/// C#: `Local_writes_run_to_completion_and_report_that_they_cannot_be_cancelled`, without its progress reports (the
/// tracked variant that reports them is not ported yet): a switch of 200 files runs to completion.
#[test]
fn local_writes_run_to_completion() {
    let sandbox = Sandbox::new("local_writes_run_to_completion");
    let repo = sandbox.init("repo");
    for index in 0..200 {
        sandbox.write(&repo, &format!("f/{index}.txt"), &format!("{index}\n"));
    }
    sandbox.commit(&repo, "one");
    run(&repo, &["branch", "other"]);
    sandbox.write(&repo, "f/1.txt", "changed\n");
    sandbox.commit(&repo, "two");
    let git = common::git();
    let location = git.open(&repo).unwrap();
    git.switch(&location, "other", &Cancel::new()).unwrap();
    assert_eq!(run(&repo, &["branch", "--show-current"]).trim(), "other");
    assert_eq!(std::fs::read_to_string(repo.join("f").join("1.txt")).unwrap().replace("\r\n", "\n"), "1\n");
}

#[test]
fn a_hook_that_fails_the_commit_surfaces_gits_message_and_leaves_no_lock() {
    let sandbox = Sandbox::new("a_hook_that_fails_the_commit_surfaces_gits_message_and_leaves_no_lock");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, ".git/hooks/pre-commit", "#!/bin/sh\necho 'refused by the hook' >&2\nexit 1\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(repo.join(".git/hooks/pre-commit"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    sandbox.write(&repo, "a.txt", "a\n");
    let git = common::git();
    let location = git.open(&repo).unwrap();
    let status = git.status(&location).unwrap();
    git.stage(&location, &status.changes).unwrap();
    let error = git.commit(&location, "blocked", None, &Cancel::new()).unwrap_err();
    assert!(error.to_string().contains("refused by the hook"), "{error}");
    assert!(!repo.join(".git").join("index.lock").exists());
    assert_eq!(git.resolve_tip(&location).unwrap(), None);
}
