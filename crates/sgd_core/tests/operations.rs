//! Local writes through the operation entry points, with and without progress. Port of the local tests of
//! `OperationTests.cs` and of what `GitOperationProgressTests.cs` says about Core's reports.
//!
//! Left out, with the reasons:
//! - `Progress_lines_are_parsed`: ported with the parser, in `progress.rs`'s unit tests.
//! - `Cancelling_a_fetch_while_receiving_...`, `Cancelling_a_push_while_writing_...`,
//!   `Remote_rewrite_keeps_its_lease_and_can_be_cancelled_while_writing`,
//!   `A_cancellation_during_local_reference_updates_is_ignored_and_the_fetch_completes`,
//!   `Cancelling_a_clone_removes_the_new_directory`: fetch, push and clone are the transport module's (`transfers.rs`),
//!   and the first three need the Throttle helper.
//!   (The lease of the rewrite test is covered by `prepare_remote_rewrite_records_the_lease_and_limits_the_difference`
//!   in `writes.rs`.)
//! - `GitOperationProgressTests.cs` tests the view model's text for a report (`A_transfer_shows_Git_phases_...`,
//!   `A_local_write_keeps_its_text_...`): that is the workspace's. What it needs from Core is below: the "Waiting"
//!   report and the reports of a local write.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Progress, is_cancelled};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// C#: `Recorder` of `OperationTests.cs`: the reports of one operation, in order. `on_report` runs on each.
struct Recorder {
    reports: Mutex<Vec<Progress>>,
}

impl Recorder {
    fn new() -> Recorder {
        Recorder { reports: Mutex::new(Vec::new()) }
    }

    fn record(&self, progress: Progress) {
        self.reports.lock().unwrap().push(progress);
    }

    fn reports(&self) -> Vec<Progress> {
        self.reports.lock().unwrap().clone()
    }

    fn phases(&self) -> Vec<String> {
        self.reports().into_iter().map(|report| report.phase).collect()
    }
}

/// 200 files, a commit, a branch `other` at it and a second commit on main that changes one file.
fn repository_with_a_branch(sandbox: &Sandbox) -> PathBuf {
    let repo = sandbox.init("repo");
    for index in 0..200 {
        sandbox.write(&repo, &format!("f/{index}.txt"), &format!("{index}\n"));
    }
    sandbox.commit(&repo, "one");
    run(&repo, &["branch", "other"]);
    sandbox.write(&repo, "f/1.txt", "changed\n");
    sandbox.commit(&repo, "two");
    repo
}

/// C#: `Local_writes_run_to_completion_and_report_that_they_cannot_be_cancelled`: the token is cancelled by the first
/// report, and the switch still runs to completion; no report offers Cancel.
#[test]
fn local_writes_run_to_completion_and_report_that_they_cannot_be_cancelled() {
    let sandbox = Sandbox::new("local_writes_run_to_completion_and_report_that_they_cannot_be_cancelled");
    let repo = repository_with_a_branch(&sandbox);
    let git = common::git();
    let location = git.open(&repo).unwrap();
    let recorder = Recorder::new();
    let cancel = Cancel::new();
    let on_report = |progress: Progress| {
        recorder.record(progress);
        cancel.cancel();
    };
    git.switch(&location, "other", Some(&on_report), &cancel).unwrap();
    assert_eq!(run(&repo, &["branch", "--show-current"]).trim(), "other");
    assert_eq!(std::fs::read_to_string(repo.join("f").join("1.txt")).unwrap().replace("\r\n", "\n"), "1\n");
    let reports = recorder.reports();
    assert!(!reports.is_empty(), "a local write reports at least that it started");
    assert!(reports.iter().all(|report| !report.can_cancel), "{reports:?}");
    assert_eq!(reports[0].phase, Progress::FINISHING);
}

/// Without a report callback the switch is the plain write: it runs to completion too.
#[test]
fn a_switch_without_progress_runs_to_completion() {
    let sandbox = Sandbox::new("a_switch_without_progress_runs_to_completion");
    let repo = repository_with_a_branch(&sandbox);
    let git = common::native([]);
    let location = git.open(&repo).unwrap();
    git.switch(&location, "other", None, &Cancel::new()).unwrap();
    assert_eq!(run(&repo, &["branch", "--show-current"]).trim(), "other");
    assert_eq!(std::fs::read_to_string(repo.join("f").join("1.txt")).unwrap().replace("\r\n", "\n"), "1\n");
}

#[test]
fn a_switch_that_git_refuses_reports_its_message() {
    let sandbox = Sandbox::new("a_switch_that_git_refuses_reports_its_message");
    let repo = repository_with_a_branch(&sandbox);
    let git = common::native([]);
    let location = git.open(&repo).unwrap();
    let recorder = Recorder::new();
    let error = git.switch(&location, "missing", Some(&|progress| recorder.record(progress)), &Cancel::new());
    let error = error.unwrap_err();
    assert!(!is_cancelled(&error));
    assert!(error.to_string().contains("missing"), "{error}");
    assert_eq!(run(&repo, &["branch", "--show-current"]).trim(), "main");
    assert!(recorder.reports().iter().all(|report| !report.can_cancel));
}

/// The merge's reports (a fast-forward of 200 files) are those of a local write, and the merge happens.
#[test]
fn a_merge_with_progress_fast_forwards_and_reports_that_it_cannot_be_cancelled() {
    let sandbox = Sandbox::new("a_merge_with_progress_fast_forwards_and_reports_that_it_cannot_be_cancelled");
    let repo = repository_with_a_branch(&sandbox);
    run(&repo, &["switch", "--quiet", "other"]);
    let git = common::native([]);
    let location = git.open(&repo).unwrap();
    let head = run(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    let recorder = Recorder::new();
    let cancel = Cancel::new();
    let on_report = |progress: Progress| {
        recorder.record(progress);
        cancel.cancel();
    };
    git.merge_branch(&location, "other", &head, "main", Some(&on_report), &cancel).unwrap();
    assert_eq!(run(&repo, &["rev-parse", "HEAD"]).trim(), run(&repo, &["rev-parse", "main"]).trim());
    assert_eq!(std::fs::read_to_string(repo.join("f").join("1.txt")).unwrap().replace("\r\n", "\n"), "changed\n");
    let reports = recorder.reports();
    assert!(!reports.is_empty() && reports.iter().all(|report| !report.can_cancel), "{reports:?}");

    // A stale head is refused before Git runs, with the same message as without progress.
    let refused =
        git.merge_branch(&location, "other", &head, "main", Some(&|progress| recorder.record(progress)), &cancel);
    assert!(refused.is_err(), "the branch moved since `head`");
}

#[test]
fn a_commit_with_progress_commits_and_reports_that_it_cannot_be_cancelled() {
    let sandbox = Sandbox::new("a_commit_with_progress_commits_and_reports_that_it_cannot_be_cancelled");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    let git = common::git();
    let location = git.open(&repo).unwrap();
    let status = git.status(&location).unwrap();
    git.stage(&location, &status.changes).unwrap();
    let recorder = Recorder::new();
    git.commit(&location, "First", None, Some(&|progress| recorder.record(progress)), &Cancel::new()).unwrap();
    assert_eq!(run(&repo, &["log", "-1", "--format=%s"]).trim(), "First");
    let reports = recorder.reports();
    assert!(!reports.is_empty() && reports.iter().all(|report| !report.can_cancel), "{reports:?}");
    // A blank message is refused before anything is reported.
    let blank = git.commit(&location, " ", None, Some(&|progress| recorder.record(progress)), &Cancel::new());
    assert!(blank.is_err());
    assert_eq!(recorder.reports().len(), reports.len());
}

#[test]
fn a_worktree_added_with_progress_exists_and_reports_that_it_cannot_be_cancelled() {
    let sandbox = Sandbox::new("a_worktree_added_with_progress_exists_and_reports_that_it_cannot_be_cancelled");
    let repo = repository_with_a_branch(&sandbox);
    let git = common::git();
    let location = git.open(&repo).unwrap();
    let linked = sandbox.path(&["linked"]);
    let recorder = Recorder::new();
    git.add_worktree(
        &location,
        &linked,
        "feature",
        Some("main"),
        Some(&|progress| recorder.record(progress)),
        &Cancel::new(),
    )
    .unwrap();
    assert!(linked.join("f").join("1.txt").is_file());
    assert_eq!(run(&linked, &["branch", "--show-current"]).trim(), "feature");
    let reports = recorder.reports();
    assert!(!reports.is_empty() && reports.iter().all(|report| !report.can_cancel), "{reports:?}");
}

fn a_failing_hook(name: &str, with_progress: bool) {
    let sandbox = Sandbox::new(name);
    let repo = sandbox.init("repo");
    sandbox.write(
        &repo,
        ".git/hooks/pre-commit",
        "#!/bin/sh
echo 'refused by the hook' >&2
exit 1
",
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(repo.join(".git/hooks/pre-commit"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    sandbox.write(
        &repo, "a.txt", "a
",
    );
    // (command route: it reports progress for a commit in its own words; goes with it)
    let git = if with_progress { common::git() } else { common::native([]) };
    let location = git.open(&repo).unwrap();
    let status = git.status(&location).unwrap();
    git.stage(&location, &status.changes).unwrap();
    let recorder = Recorder::new();
    let report = |progress: Progress| recorder.record(progress);
    let error = git
        .commit(&location, "blocked", None, with_progress.then_some(&report as &dyn Fn(Progress)), &Cancel::new())
        .unwrap_err();
    assert!(error.to_string().contains("refused by the hook"), "{error}");
    assert!(!repo.join(".git").join("index.lock").exists());
    assert_eq!(git.resolve_tip(&location).unwrap(), None);
    assert_eq!(!recorder.reports().is_empty(), with_progress);
}

#[test]
fn a_hook_that_fails_the_commit_surfaces_gits_message_and_leaves_no_lock() {
    a_failing_hook("a_hook_that_fails_the_commit_surfaces_gits_message_and_leaves_no_lock", false);
}

#[test]
fn a_hook_that_fails_a_commit_with_progress_surfaces_gits_message_too() {
    a_failing_hook("a_hook_that_fails_a_commit_with_progress_surfaces_gits_message_too", true);
}

/// A hook script that says it started (a file next to the repository) and holds the write lock until `release` exists.
fn blocking_hook(sandbox: &Sandbox, repo: &Path) {
    sandbox.write(
        repo,
        ".git/hooks/pre-commit",
        "#!/bin/sh\ntouch ../hook-started\nwhile [ ! -f ../hook-release ]; do sleep 0.05; done\nexit 0\n",
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(repo.join(".git/hooks/pre-commit"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn wait_for(what: &str, condition: impl Fn() -> bool) {
    let started = std::time::Instant::now();
    while !condition() {
        assert!(started.elapsed() < std::time::Duration::from_secs(30), "timed out waiting for {what}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// While a commit (held up by its hook) holds the write lock, a switch with progress reports "Waiting" first, with
/// Cancel offered; once the lock is free it runs and its reports no longer offer Cancel (C#: `Waiting_for_another_write_is_said`
/// and the local write's reports).
#[test]
fn a_write_behind_another_reports_waiting_then_runs_to_completion() {
    let sandbox = Sandbox::new("a_write_behind_another_reports_waiting_then_runs_to_completion");
    let repo = repository_with_a_branch(&sandbox);
    blocking_hook(&sandbox, &repo);
    sandbox.write(&repo, "held.txt", "held\n");
    let git = common::native([]);
    let location = git.open(&repo).unwrap();
    let status = git.status(&location).unwrap();
    git.stage(&location, &status.changes).unwrap();
    let recorder = Recorder::new();
    let release = sandbox.path(&["hook-release"]);
    std::thread::scope(|scope| {
        let holder = scope.spawn(|| git.commit(&location, "held up", None, None, &Cancel::new()));
        wait_for("the hook to start", || sandbox.path(&["hook-started"]).exists());
        let waiter =
            scope.spawn(|| git.switch(&location, "other", Some(&|progress| recorder.record(progress)), &Cancel::new()));
        wait_for("the Waiting report", || recorder.phases().iter().any(|phase| phase == Progress::WAITING));
        assert_eq!(run(&repo, &["branch", "--show-current"]).trim(), "main", "the switch waits");
        std::fs::write(&release, "").unwrap();
        holder.join().unwrap().unwrap();
        waiter.join().unwrap().unwrap();
    });
    assert_eq!(run(&repo, &["branch", "--show-current"]).trim(), "other");
    let reports = recorder.reports();
    assert_eq!(reports[0].phase, Progress::WAITING);
    assert!(reports[0].can_cancel);
    assert!(reports[1..].iter().all(|report| !report.can_cancel), "{reports:?}");
}

/// The token ends the wait for the lock, and only that: the commit that holds the lock completes, the switch never
/// starts.
#[test]
fn cancelling_a_local_write_that_waits_leaves_the_repository_alone() {
    let sandbox = Sandbox::new("cancelling_a_local_write_that_waits_leaves_the_repository_alone");
    let repo = repository_with_a_branch(&sandbox);
    blocking_hook(&sandbox, &repo);
    sandbox.write(&repo, "held.txt", "held\n");
    let git = common::native([]);
    let location = git.open(&repo).unwrap();
    let status = git.status(&location).unwrap();
    git.stage(&location, &status.changes).unwrap();
    let recorder = Recorder::new();
    let waiting = Cancel::new();
    let release = sandbox.path(&["hook-release"]);
    std::thread::scope(|scope| {
        let holder = scope.spawn(|| git.commit(&location, "held up", None, None, &Cancel::new()));
        wait_for("the hook to start", || sandbox.path(&["hook-started"]).exists());
        let waiter =
            scope.spawn(|| git.switch(&location, "other", Some(&|progress| recorder.record(progress)), &waiting));
        wait_for("the Waiting report", || recorder.phases().iter().any(|phase| phase == Progress::WAITING));
        waiting.cancel();
        let error = waiter.join().unwrap().unwrap_err();
        assert!(is_cancelled(&error), "{error}");
        std::fs::write(&release, "").unwrap();
        holder.join().unwrap().unwrap();
    });
    assert_eq!(run(&repo, &["branch", "--show-current"]).trim(), "main");
    assert_eq!(run(&repo, &["log", "-1", "--format=%s"]).trim(), "held up");
    assert_eq!(recorder.phases(), [Progress::WAITING]);
}
