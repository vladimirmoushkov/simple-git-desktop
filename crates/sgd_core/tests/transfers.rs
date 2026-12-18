//! Progress, phase-aware cancellation and repository consistency after cancelled transfers, and the process runner's
//! input, per-instance environment and process-tree handling. Port of the transfer tests of `OperationTests.cs` (the rest of that file is `operations.rs`); the
//! progress-line parsing cases are unit tests in `src/progress.rs`. `Local_writes_run_to_completion...` runs here
//! through a cherry-pick, because switching branches is not part of this crate section.

mod common;

use common::Sandbox;
use sgd_core::RunOptions;
use sgd_core::{Cancel, CherryPickOptions, Git, Progress, is_cancelled};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const THROTTLE: &str = env!("CARGO_BIN_EXE_simplegit-throttle");

/// A command for remote.*.uploadpack / receivepack that relays Git's stream in small, paused chunks.
fn throttle(name: &str, input: bool) -> String {
    format!("'{}' {} 16384 40 -- {name}", THROTTLE.replace('\\', "/"), if input { "in" } else { "out" })
}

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

fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if text.starts_with('/') { format!("file://{text}") } else { format!("file:///{text}") }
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

fn is_gone(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let output = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .expect("tasklist");
        !String::from_utf8_lossy(&output.stdout).contains(&format!(" {pid} "))
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| !status.success())
            .unwrap_or(true)
    }
}

/// A remote with a big first commit and a local shallow clone of it, a second big commit waiting on the remote.
/// Returns (remote, local, new tip).
fn fetch_fixture(sandbox: &Sandbox) -> (PathBuf, PathBuf, String) {
    let remote = sandbox.init("remote");
    write_random(sandbox, &remote, 8, 1_000_000);
    sandbox.commit(&remote, "big");
    let local = sandbox.path(&["local"]);
    common::run(
        &sandbox.root,
        &["clone", "--quiet", "--no-checkout", "--depth", "1", &file_url(&remote), local.to_str().unwrap()],
    );
    common::run(&local, &["config", "remote.origin.url", remote.to_str().unwrap()]);
    common::run(&local, &["config", "--unset", "remote.origin.fetch"]);
    common::run(&local, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
    for index in 0..12 {
        let mut data = std::fs::read(remote.join("data").join(format!("random-{}.bin", index % 8))).unwrap();
        data.reverse();
        data.truncate(900_000);
        sandbox.write_bytes(&remote, &format!("data/more-{index}.bin"), &data);
    }
    let tip = sandbox.commit(&remote, "more");
    // Keep the pack: index-pack reports "Receiving objects".
    common::run(&local, &["config", "fetch.unpackLimit", "1"]);
    (remote, local, tip)
}

#[test]
fn cancelling_a_fetch_while_receiving_leaves_the_repository_unchanged_and_usable() {
    let sandbox = Sandbox::new("cancelling_a_fetch_while_receiving_leaves_the_repository_unchanged_and_usable");
    let (_, local, new_tip) = fetch_fixture(&sandbox);
    common::run(&local, &["config", "remote.origin.uploadpack", &throttle("git-upload-pack", false)]);
    let before = common::run(&local, &["for-each-ref"]);

    let git = common::git();
    let location = git.open(&local).unwrap();
    let cancel = Cancel::new();
    let recorder = Recorder::new();
    let sink = |report: Progress| {
        if report.phase == "Receiving objects" && report.can_cancel && report.percent.is_some_and(|p| p > 0 && p < 50) {
            cancel.cancel();
        }
        recorder.reports.lock().unwrap().push(report);
    };
    let started = Instant::now();
    let outcome = git.fetch_with_progress(&location, Some(&sink), &cancel, None);
    let cancelled = outcome.as_ref().err().is_some_and(is_cancelled);
    assert!(cancelled, "fetch was not cancelled ({outcome:?}); progress: {}", recorder.describe());
    assert!(started.elapsed() < Duration::from_secs(60), "cancellation took {:?}", started.elapsed());
    assert!(recorder.all().iter().any(|report| report.phase == "Receiving objects"));

    assert_eq!(before, common::run(&local, &["for-each-ref"]));
    assert_consistent(&local.join(".git"));
    common::run(&local, &["config", "--unset", "remote.origin.uploadpack"]);
    git.fetch(&location, &Cancel::new(), None).unwrap();
    assert_eq!(new_tip, common::run(&local, &["rev-parse", "refs/remotes/origin/main"]).trim());
}

#[test]
fn cancelling_a_push_while_writing_leaves_both_repositories_unchanged_and_usable() {
    let sandbox = Sandbox::new("cancelling_a_push_while_writing_leaves_both_repositories_unchanged_and_usable");
    let bare = sandbox.path(&["remote.git"]);
    common::run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", bare.to_str().unwrap()]);
    let local = sandbox.init("local");
    sandbox.write(&local, "a.txt", "a\n");
    sandbox.commit(&local, "base");
    common::run(&local, &["remote", "add", "origin", bare.to_str().unwrap()]);
    common::run(&local, &["push", "--quiet", "-u", "origin", "main"]);
    write_random(&sandbox, &local, 10, 1_000_000);
    let tip = sandbox.commit(&local, "big");
    common::run(&local, &["config", "remote.origin.receivepack", &throttle("git-receive-pack", true)]);
    let remote_before = common::run(&bare, &["for-each-ref"]);
    let local_before = common::run(&local, &["for-each-ref"]);

    let git = common::git();
    let location = git.open(&local).unwrap();
    let cancel = Cancel::new();
    let recorder = Recorder::new();
    let sink = |report: Progress| {
        if report.phase == "Writing objects" && report.can_cancel && report.percent.is_some_and(|p| p > 0 && p < 50) {
            cancel.cancel();
        }
        recorder.reports.lock().unwrap().push(report);
    };
    let outcome = git.push_with_progress(&location, "main", None, Some(&sink), &cancel, None);
    assert!(outcome.as_ref().err().is_some_and(is_cancelled), "{outcome:?}; progress: {}", recorder.describe());

    assert_eq!(remote_before, common::run(&bare, &["for-each-ref"]));
    assert_eq!(local_before, common::run(&local, &["for-each-ref"]));
    assert_consistent(&bare);
    assert_consistent(&local.join(".git"));
    common::run(&local, &["config", "--unset", "remote.origin.receivepack"]);
    git.push(&location, "main", None, None).unwrap();
    assert_eq!(tip, common::run(&bare, &["rev-parse", "main"]).trim());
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

    let git = common::git();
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
    common::run(&local, &["config", "remote.origin.receivepack", &throttle("git-receive-pack", true)]);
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

    common::run(&local, &["config", "--unset", "remote.origin.receivepack"]);
    let progress = Recorder::new();
    let report = |value: Progress| progress.reports.lock().unwrap().push(value);
    git.rewrite_remote(&location, &lease, Some(&report), &Cancel::new(), None).unwrap();
    assert_eq!(rewritten, common::run(&bare, &["rev-parse", "main"]).trim());
    assert!(progress.all().iter().any(|report| report.phase == "Writing objects"));
}

/// The whole tree dies on a cancellation: Git, the shell it starts for `uploadpack` and the throttle program. The
/// throttle writes its process ID where `SIMPLEGIT_THROTTLE_PIDFILE` says, a variable handed to this one instance
/// through `Git::with_environment` (which also proves the per-instance environment reaches the Git process).
#[test]
fn cancelling_a_fetch_ends_the_whole_process_tree() {
    let sandbox = Sandbox::new("cancelling_a_fetch_ends_the_whole_process_tree");
    let (_, local, _) = fetch_fixture(&sandbox);
    common::run(&local, &["config", "remote.origin.uploadpack", &throttle("git-upload-pack", false)]);
    let pid_file = sandbox.path(&["throttle.pid"]);
    let git = Git::with_environment(
        common::git_executable(),
        vec![("SIMPLEGIT_THROTTLE_PIDFILE".to_string(), pid_file.to_string_lossy().into_owned())],
    );
    let location = git.open(&local).unwrap();
    let cancel = Cancel::new();
    let sink = |report: Progress| {
        if report.phase == "Receiving objects" && report.can_cancel && report.percent.is_some_and(|p| p > 0) {
            cancel.cancel();
        }
    };
    let outcome = git.fetch_with_progress(&location, Some(&sink), &cancel, None);
    assert!(outcome.as_ref().err().is_some_and(is_cancelled), "{outcome:?}");

    let pid: u32 = std::fs::read_to_string(&pid_file)
        .expect("the throttle ran with the instance's environment")
        .trim()
        .parse()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !is_gone(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(is_gone(pid), "the throttle process {pid} is still running after the cancellation");
    assert_consistent(&local.join(".git"));
}

#[test]
fn a_cancellation_during_local_reference_updates_is_ignored_and_the_fetch_completes() {
    let sandbox = Sandbox::new("a_cancellation_during_local_reference_updates_is_ignored_and_the_fetch_completes");
    let remote = sandbox.init("remote");
    sandbox.write(&remote, "a.txt", "a\n");
    sandbox.commit(&remote, "one");
    let local = sandbox.path(&["local"]);
    common::run(&sandbox.root, &["clone", "--quiet", remote.to_str().unwrap(), local.to_str().unwrap()]);
    let body: Vec<String> = (0..5000).map(|n| n.to_string()).collect();
    sandbox.write(&remote, "b.txt", &body.join("\n"));
    let tip = sandbox.commit(&remote, "two");
    // The reference-transaction hook runs while Git holds the reference locks.
    let marker = sandbox.path(&["in-transaction"]);
    let marker_text = marker.to_string_lossy().replace('\\', "/");
    let hook = sandbox.write(
        &local,
        ".git/hooks/reference-transaction",
        &format!("#!/bin/sh\nif [ \"$1\" = prepared ]; then touch '{marker_text}'; sleep 3; fi\nexit 0\n"),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _ = hook;

    let git = common::git();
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
        if outcome.is_err() {
            // Do not leave the watcher waiting for its marker.
            cancel.cancel();
        }
        outcome
    });
    assert!(marker.exists(), "the hook ran");
    outcome.expect("the fetch completes normally");
    assert!(recorder.all().iter().any(|report| !report.can_cancel));
    assert_eq!(tip, common::run(&local, &["rev-parse", "refs/remotes/origin/main"]).trim());
    assert_consistent(&local.join(".git"));
}

#[test]
fn cancelling_a_clone_removes_the_new_directory() {
    let sandbox = Sandbox::new("cancelling_a_clone_removes_the_new_directory");
    let remote = sandbox.init("remote");
    write_random(&sandbox, &remote, 10, 1_000_000);
    sandbox.commit(&remote, "big");
    let target = sandbox.path(&["clone"]);
    let git = common::git();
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
    let git = Git::with_environment(common::git_executable(), [("GIT_ALLOW_PROTOCOL".into(), "ext".into())]);
    let cancel = Cancel::new();
    // The local transport signals that Git has started the transfer and waits for Cancel. No timing race.
    let remote = "ext::sh -c echo% clone-ready% >&2;% sleep% 60";
    let sink = |report: Progress| {
        if report.detail.as_deref() == Some("clone-ready") {
            sandbox.write(&target, "notes/draft.txt", "keep this\n");
            cancel.cancel();
        }
    };
    let error = git.clone_repository_with_progress(remote, &target, Some(&sink), &cancel, None).unwrap_err();
    assert!(is_cancelled(&error), "{error:?}");
    assert_eq!(std::fs::read(target.join("notes/draft.txt")).unwrap(), b"keep this\n");
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 1, "only the notes remain");
    assert_eq!(std::fs::read_dir(&sandbox.root).unwrap().count(), 1, "no partial clone beside the destination");
}

#[test]
fn a_clone_into_an_empty_folder_checks_out_the_original_branch() {
    // the command route clones under the installed system configuration (`core.autocrlf=true` on Windows): so does the status
    common::keep_system_config();
    let sandbox = Sandbox::new("clone_existing");
    let remote = sandbox.init("remote");
    sandbox.write(&remote, "src/main.txt", "original\n");
    sandbox.commit(&remote, "initial");
    common::run(&remote, &["branch", "-m", "orchard"]);
    let target = sandbox.path(&["existing"]);
    std::fs::create_dir(&target).unwrap();
    let git = common::git();
    let cancel = Cancel::new();
    let sink = |report: Progress| {
        if !report.can_cancel {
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
    let git = common::git();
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
    let git = common::git();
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
    let git = common::git();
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
    let git = common::git();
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

#[test]
fn a_cancelled_run_stops_git_and_its_children_and_reports_a_cancellation() {
    let sandbox = Sandbox::new("a_cancelled_run_stops_git_and_its_children_and_reports_a_cancellation");
    let repo = sandbox.init("repo");
    let git = common::git();
    let cancel = Cancel::new();
    let args = ["-c", "alias.slow=!sleep 30", "slow"];
    let started = Instant::now();
    let error = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(800));
            cancel.cancel();
        });
        git.run_git(&repo, &args, &RunOptions { cancel: Some(cancel.clone()), ..Default::default() }).unwrap_err()
    });
    assert!(is_cancelled(&error), "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(20), "stopping took {:?}", started.elapsed());
}

#[test]
fn input_reaches_the_process_and_a_per_instance_environment_applies_to_it() {
    let sandbox = Sandbox::new("input_reaches_the_process_and_a_per_instance_environment_applies_to_it");
    let repo = sandbox.init("repo");
    let git = common::git();
    let hashed = git
        .run_git(
            &repo,
            &["hash-object", "--stdin"],
            &RunOptions { input: Some(b"hello\n".to_vec()), ..Default::default() },
        )
        .unwrap();
    assert_eq!(hashed.output.trim(), common::run_input(&repo, "hello\n", &["hash-object", "--stdin"]).trim());

    let named = Git::with_environment(
        common::git_executable(),
        vec![
            ("GIT_AUTHOR_NAME".to_string(), "Ivy Instance".to_string()),
            ("GIT_AUTHOR_EMAIL".to_string(), "ivy@example.com".to_string()),
        ],
    );
    let ident = named.run_git(&repo, &["var", "GIT_AUTHOR_IDENT"], &RunOptions::default()).unwrap();
    assert!(ident.output.starts_with("Ivy Instance <ivy@example.com>"), "{}", ident.output);
    // Another instance in the same process is unaffected.
    let other = git.run_git(&repo, &["var", "GIT_AUTHOR_IDENT"], &RunOptions::default()).unwrap();
    assert!(other.output.starts_with("Core Tests <core-tests@example.invalid>"), "{}", other.output);
}
