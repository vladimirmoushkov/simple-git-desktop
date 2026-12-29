//! Progress, phase-aware cancellation and repository consistency after cancelled transfers. Port of the transfer tests of
//! `OperationTests.cs` (the rest of that file is `operations.rs`; what its cases say about the program that ran Git is in
//! `old_route_choice.rs`); the progress-line parsing cases are unit tests in `src/progress.rs`. `Local_writes_run_to_completion...` runs here
//! through a cherry-pick, because switching branches is not part of this crate section.

mod common;

use common::Sandbox;
use sgd_core::{Cancel, CherryPickOptions, Progress, is_cancelled};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Deterministic incompressible bytes (a fixed-seed xorshift), so packs stay big.
fn random_bytes(seed: u64, length: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut data = Vec::with_capacity(length + 8);
    while data.len() < length {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        data.extend_from_slice(&state.to_le_bytes());
    }
    data.truncate(length);
    data
}

fn write_random(sandbox: &Sandbox, repo: &Path, files: usize, bytes: usize) {
    for index in 0..files {
        sandbox.write_bytes(repo, &format!("data/random-{index}.bin"), &random_bytes(7 + index as u64, bytes));
    }
}

fn assert_consistent(repository: &Path) {
    common::run(repository, &["fsck", "--no-progress", "--no-dangling"]);
    let mut locks = Vec::new();
    collect_locks(repository, &mut locks);
    assert!(locks.is_empty(), "lock files left behind: {locks:?}");
}

fn collect_locks(directory: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_locks(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "lock") {
            found.push(path);
        }
    }
}

/// Records the reports and lets the test react to each one (on the thread that called the operation).
struct Recorder {
    reports: Mutex<Vec<Progress>>,
}

impl Recorder {
    fn new() -> Recorder {
        Recorder { reports: Mutex::new(Vec::new()) }
    }

    fn all(&self) -> Vec<Progress> {
        self.reports.lock().unwrap().clone()
    }

    fn describe(&self) -> String {
        let mut seen: Vec<String> = Vec::new();
        for report in self.all() {
            let text = format!("{} {:?} {} {:?}", report.phase, report.percent, report.can_cancel, report.detail);
            if !text.starts_with("remote:") && !seen.contains(&text) {
                seen.push(text);
            }
        }
        seen.truncate(60);
        seen.join(" | ")
    }
}

/// C#: `Remote_rewrite_keeps_its_lease_and_can_be_cancelled_while_writing`: a stale lease is refused, and a fresh one
/// cancelled while objects are written changes nothing and stays usable.
#[test]
fn remote_rewrite_keeps_its_lease_and_can_be_cancelled_while_writing() {
    let sandbox = Sandbox::new("remote_rewrite_keeps_its_lease_and_can_be_cancelled_while_writing");
    let bare = sandbox.path(&["remote.git"]);
    common::run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", bare.to_str().unwrap()]);
    let local = sandbox.init("local");
    sandbox.write(&local, "a.txt", "a\n");
    sandbox.commit(&local, "base");
    sandbox.write(&local, "b.txt", "published\n");
    sandbox.commit(&local, "published");
    common::run(&local, &["remote", "add", "origin", bare.to_str().unwrap()]);
    common::run(&local, &["push", "--quiet", "-u", "origin", "main"]);
    // Rewrite the published commit locally (one behind, one ahead) with a large replacement.
    common::run(&local, &["reset", "--quiet", "--hard", "HEAD~1"]);
    write_random(&sandbox, &local, 10, 1_000_000);
    let rewritten = sandbox.commit(&local, "rewritten");

    let git = common::native([]);
    let location = git.open(&local).unwrap();

    // A stale lease: the remote moves after the rewrite was prepared.
    let stale = git.prepare_remote_rewrite(&location, "main", &rewritten, &Cancel::new()).unwrap();
    let other = sandbox.path(&["other"]);
    common::run(&sandbox.root, &["clone", "--quiet", bare.to_str().unwrap(), other.to_str().unwrap()]);
    sandbox.write(&other, "c.txt", "someone else\n");
    sandbox.commit(&other, "someone else");
    common::run(&other, &["push", "--quiet", "origin", "main"]);
    let advanced = common::run(&bare, &["rev-parse", "main"]).trim().to_string();
    assert!(git.rewrite_remote(&location, &stale, None, &Cancel::new(), None).is_err());
    assert_eq!(advanced, common::run(&bare, &["rev-parse", "main"]).trim());

    // A fresh lease, cancelled while objects are written: nothing changes and the lease stays usable.
    git.fetch(&location, &Cancel::new(), None).unwrap();
    let lease = git.prepare_remote_rewrite(&location, "main", &rewritten, &Cancel::new()).unwrap();
    let remote_before = common::run(&bare, &["for-each-ref"]);
    let local_before = common::run(&local, &["for-each-ref"]);
    let cancel = Cancel::new();
    let recorder = Recorder::new();
    let sink = |report: Progress| {
        if report.phase == "Writing objects" && report.can_cancel && report.percent.is_some_and(|p| p > 0 && p < 50) {
            cancel.cancel();
        }
        recorder.reports.lock().unwrap().push(report);
    };
    let outcome = git.rewrite_remote(&location, &lease, Some(&sink), &cancel, None);
    assert!(outcome.as_ref().err().is_some_and(is_cancelled), "{outcome:?}; progress: {}", recorder.describe());
    assert_eq!(remote_before, common::run(&bare, &["for-each-ref"]));
    assert_eq!(local_before, common::run(&local, &["for-each-ref"]));
    assert_consistent(&bare);
    assert_consistent(&local.join(".git"));

    let progress = Recorder::new();
    let report = |value: Progress| progress.reports.lock().unwrap().push(value);
    git.rewrite_remote(&location, &lease, Some(&report), &Cancel::new(), None).unwrap();
    assert_eq!(rewritten, common::run(&bare, &["rev-parse", "main"]).trim());
    assert!(progress.all().iter().any(|report| report.phase == "Writing objects"));
}

/// A cancel while the `reference-transaction` hook is asked (`prepared`): nothing is written yet, so the fetch ends as
/// cancelled with every reference as it was, and the next fetch brings it all. (The hook that Cancel has ended is not started
/// again to be told `aborted`: one that hangs would do so again.) Once the references are written (`committed`) it comes too
/// late: the fetch is done, and says so.
#[test]
fn a_cancel_during_the_reference_updates_stops_all_of_them_or_none() {
    for state in ["prepared", "committed"] {
        let sandbox = Sandbox::new(&format!("cancel_in_the_references_{state}"));
        let remote = sandbox.init("remote");
        sandbox.write(&remote, "a.txt", "a\n");
        let before = sandbox.commit(&remote, "one");
        let local = sandbox.path(&["local"]);
        common::run(&sandbox.root, &["clone", "--quiet", remote.to_str().unwrap(), local.to_str().unwrap()]);
        let body: Vec<String> = (0..5000).map(|n| n.to_string()).collect();
        sandbox.write(&remote, "b.txt", &body.join("\n"));
        let tip = sandbox.commit(&remote, "two");
        common::run(&remote, &["branch", "another"]);
        let (marker, states) = (sandbox.path(&["in-transaction"]), sandbox.path(&["states"]));
        let [marker_text, states_text] = [&marker, &states].map(|path| path.to_string_lossy().replace('\\', "/"));
        let hook = format!(
            "#!/bin/sh\necho $1 >> '{states_text}'\n\
             if [ \"$1\" = {state} ] && ! [ -e '{marker_text}' ]; then touch '{marker_text}'; sleep 3; fi\nexit 0\n"
        );
        common::write_hook(local.join(".git/hooks/reference-transaction"), hook).unwrap();

        let git = common::native([]);
        let location = git.open(&local).unwrap();
        let cancel = Cancel::new();
        let recorder = Recorder::new();
        let outcome = std::thread::scope(|scope| {
            // The hook marks the transaction; cancel only then.
            scope.spawn(|| {
                let deadline = Instant::now() + Duration::from_secs(60);
                while !marker.exists() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(20));
                }
                cancel.cancel();
            });
            let sink = |report: Progress| recorder.reports.lock().unwrap().push(report);
            let outcome = git.fetch_with_progress(&location, Some(&sink), &cancel, None);
            // Do not leave the watcher waiting for its marker.
            cancel.cancel();
            outcome
        });
        assert!(marker.exists(), "{state}: the hook ran");
        assert!(recorder.all().iter().any(|report| !report.can_cancel), "{state}");
        let heads =
            || common::run(&local, &["for-each-ref", "--format=%(refname:lstrip=3) %(objectname)", "refs/remotes"]);
        let old = format!("HEAD {before}\nmain {before}\n");
        let new = format!("HEAD {tip}\nanother {tip}\nmain {tip}\n");
        let said = std::fs::read_to_string(&states).unwrap();
        let said: Vec<&str> = said.lines().collect();
        if state == "prepared" {
            let error = outcome.expect_err("the cancel came before anything was written");
            assert!(is_cancelled(&error), "{error:#}");
            assert_eq!(heads(), old, "a reference changed");
            assert_eq!(said.last(), Some(&"prepared"), "{said:?}");
            assert_consistent(&local.join(".git"));
            git.fetch(&location, &Cancel::new(), None).expect("the next fetch");
        } else {
            outcome.expect("the references are written: the fetch is done");
            assert!(said.contains(&"committed"), "{said:?}");
        }
        assert_eq!(heads(), new, "{state}");
        assert_consistent(&local.join(".git"));
    }
}

#[test]
fn cancelling_a_clone_removes_the_new_directory() {
    let sandbox = Sandbox::new("cancelling_a_clone_removes_the_new_directory");
    let remote = sandbox.init("remote");
    write_random(&sandbox, &remote, 10, 1_000_000);
    sandbox.commit(&remote, "big");
    let target = sandbox.path(&["clone"]);
    let git = common::native([]);
    let cancel = Cancel::new();
    let sink = |report: Progress| {
        if matches!(report.phase.as_str(), "Receiving objects" | "Compressing objects" | "remote: Compressing objects")
            && report.can_cancel
        {
            cancel.cancel();
        }
    };
    let outcome = git.clone_repository_with_progress(remote.to_str().unwrap(), &target, Some(&sink), &cancel, None);
    match outcome {
        // The clone finished before any cancellable progress arrived: nothing to verify.
        Ok(_) => assert!(target.join(".git").is_dir()),
        Err(error) => {
            assert!(is_cancelled(&error), "{error:?}");
            assert!(!target.exists(), "the new directory is removed");
        }
    }
}

#[test]
fn cancelling_a_clone_preserves_files_added_during_the_transfer() {
    let sandbox = Sandbox::new("clone_preserves_files");
    let target = sandbox.path(&["existing"]);
    std::fs::create_dir(&target).unwrap();
    let source = sandbox.init("remote");
    write_random(&sandbox, &source, 10, 1_000_000);
    sandbox.commit(&source, "big");
    let git = common::native([]);
    let cancel = Cancel::new();
    let sink = |report: Progress| {
        if report.phase == "Receiving objects" && report.can_cancel {
            sandbox.write(&target, "notes/draft.txt", "keep this\n");
            cancel.cancel();
        }
    };
    let error =
        git.clone_repository_with_progress(source.to_str().unwrap(), &target, Some(&sink), &cancel, None).unwrap_err();
    assert!(is_cancelled(&error), "{error:?}");
    assert_eq!(std::fs::read(target.join("notes/draft.txt")).unwrap(), b"keep this\n");
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 1, "only the notes remain");
    assert_eq!(std::fs::read_dir(&sandbox.root).unwrap().count(), 2, "no partial clone beside the destination");
}

#[test]
fn a_clone_into_an_empty_folder_checks_out_the_original_branch() {
    let sandbox = Sandbox::new("clone_existing");
    let remote = sandbox.init("remote");
    sandbox.write(&remote, "src/main.txt", "original\n");
    sandbox.commit(&remote, "initial");
    common::run(&remote, &["branch", "-m", "orchard"]);
    let target = sandbox.path(&["existing"]);
    std::fs::create_dir(&target).unwrap();
    let git = common::native([]);
    let cancel = Cancel::new();
    let sink = |report: Progress| {
        if report.phase == "Updating files" && !report.can_cancel {
            cancel.cancel();
        }
    };
    let clone =
        git.clone_repository_with_progress(remote.to_str().unwrap(), &target, Some(&sink), &cancel, None).unwrap();
    assert!(cancel.is_cancelled(), "the final checkout must report that it runs to completion");
    assert_eq!(clone, git.open(&target).unwrap());
    assert_eq!(common::run(&target, &["symbolic-ref", "HEAD"]), "refs/heads/orchard\n");
    assert_eq!(common::run(&target, &["rev-parse", "--abbrev-ref", "@{upstream}"]), "origin/orchard\n");
    assert_eq!(common::run(&target, &["status", "--porcelain"]), "");
    assert_eq!(std::fs::read_to_string(target.join("src/main.txt")).unwrap().trim_end(), "original");
    assert_eq!(std::fs::read_dir(&sandbox.root).unwrap().count(), 2);
}

#[test]
fn a_clone_with_an_unborn_head_opens_without_a_checkout() {
    let sandbox = Sandbox::new("clone_unborn");
    let remote = sandbox.init("remote");
    let target = sandbox.path(&["copy"]);
    let git = common::native([]);
    let clone =
        git.clone_repository_with_progress(remote.to_str().unwrap(), &target, None, &Cancel::new(), None).unwrap();
    assert_eq!(clone, git.open(&target).unwrap());
    assert_eq!(git.resolve_tip(&clone).unwrap(), None);
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 1);
}

#[test]
fn a_clone_refuses_a_destination_that_filled_during_transfer() {
    let sandbox = Sandbox::new("clone_conflict");
    let remote = sandbox.init("remote");
    sandbox.write(&remote, "file.txt", "from origin\n");
    sandbox.commit(&remote, "initial");
    let target = sandbox.path(&["existing"]);
    std::fs::create_dir(&target).unwrap();
    let git = common::native([]);
    let sink = |report: Progress| {
        if !report.can_cancel {
            sandbox.write(&target, "file.txt", "from another process\n");
        }
    };
    let result =
        git.clone_repository_with_progress(remote.to_str().unwrap(), &target, Some(&sink), &Cancel::new(), None);
    assert!(result.unwrap_err().to_string().contains("no longer empty"));
    assert_eq!(std::fs::read(target.join("file.txt")).unwrap(), b"from another process\n");
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 1);
}

#[test]
fn a_clone_with_a_cancelled_token_does_not_start_git() {
    let sandbox = Sandbox::new("a_clone_with_a_cancelled_token_does_not_start_git");
    let remote = sandbox.init("remote");
    sandbox.write(&remote, "a.txt", "a\n");
    sandbox.commit(&remote, "one");
    let target = sandbox.path(&["clone"]);
    let git = common::native([]);
    let cancel = Cancel::new();
    cancel.cancel();
    let error = git.clone_repository(remote.to_str().unwrap(), &target, &cancel, None).unwrap_err();
    assert!(is_cancelled(&error), "{error:?}");
    assert!(!target.exists());
    assert_eq!(git.processes_started(), 0);
}

#[test]
fn local_writes_run_to_completion_and_report_that_they_cannot_be_cancelled() {
    let sandbox = Sandbox::new("local_writes_run_to_completion_and_report_that_they_cannot_be_cancelled");
    let repo = sandbox.init("repo");
    for index in 0..200 {
        sandbox.write(&repo, &format!("f/{index}.txt"), &format!("{index}\n"));
    }
    sandbox.commit(&repo, "one");
    common::run(&repo, &["switch", "--quiet", "-c", "feature"]);
    sandbox.write(&repo, "f/1.txt", "changed\n");
    let picked = sandbox.commit(&repo, "two");
    common::run(&repo, &["switch", "--quiet", "main"]);
    let git = common::native([]);
    let location = git.open(&repo).unwrap();
    let cancel = Cancel::new();
    let recorder = Recorder::new();
    let sink = |report: Progress| {
        cancel.cancel();
        recorder.reports.lock().unwrap().push(report);
    };
    let result = git.cherry_pick(&location, &[picked], &CherryPickOptions::default(), Some(&sink), &cancel);
    // The token was cancelled by the first report; Git had started, so the pick completes.
    let result = result.expect("a local write is not cancellable once started");
    assert!(result.completed());
    assert_eq!(common::run(&repo, &["log", "-1", "--format=%s"]).trim(), "two");
    assert!(recorder.all().iter().all(|report| !report.can_cancel));
}
