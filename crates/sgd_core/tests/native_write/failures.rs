//! Task 3: failure injection. Lock files made by the test, handles that block the final rename (Windows), waiting
//! for a lock, a stale preflight, and killing a child process (`examples/write_probe.rs`) between two durable steps.

use super::index_ops::native_stage;
use super::index_txn::IndexTxn;
use super::rawindex::{Checksum, RawIndex, sha1};
use super::*;
use git2::{ErrorCode, Repository};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

fn raw(dir: &Path) -> RawIndex {
    RawIndex::read(&git_dir(dir).join("index")).unwrap()
}

// ------------------------------------------------------------- the child

fn probe_path() -> PathBuf {
    let name = if cfg!(windows) { "write_probe.exe" } else { "write_probe" };
    if let Some(explicit) = std::env::var_os("WRITE_PROBE") {
        return PathBuf::from(explicit);
    }
    let exe = std::env::current_exe().unwrap();
    for ancestor in exe.ancestors().skip(1) {
        let candidate = ancestor.join("examples").join(name);
        if candidate.exists() {
            return candidate;
        }
    }
    panic!(
        "build the probe first: cargo build -p sgd_core --profile dev-opt --locked --example write_probe (or set WRITE_PROBE)"
    );
}

struct Probe {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl Probe {
    fn start(args: &[&str]) -> Probe {
        let mut command = Command::new(probe_path());
        command.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let mut child = command.spawn().expect("start write_probe");
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Probe { child, stdin, stdout }
    }

    /// Reads lines until `STEP <name>` (or the given marker) arrives.
    fn wait_for(&mut self, marker: &str) {
        loop {
            let mut line = String::new();
            let n = self.stdout.read_line(&mut line).expect("read the probe's output");
            assert!(n > 0, "the probe ended before reporting {marker}");
            if line.trim() == marker {
                return;
            }
        }
    }

    fn go(&mut self) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "go").unwrap();
        stdin.flush().unwrap();
    }

    /// Kills the child (it is ours, by handle) and waits for it.
    fn kill(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn finish(mut self) {
        drop(self.stdin.take());
        assert!(self.child.wait().unwrap().success(), "the probe failed");
    }
}

/// Runs the probe up to `stop` (sending "go" after the earlier steps) and kills it there.
fn kill_at(args: &[&str], steps: &[&str], stop: &str) {
    let mut probe = Probe::start(args);
    for step in steps {
        probe.wait_for(&format!("STEP {step}"));
        if *step == stop {
            probe.kill();
            return;
        }
        probe.go();
    }
    panic!("step {stop} not among {steps:?}");
}

fn reflog_lines(dir: &Path, name: &str) -> Vec<String> {
    std::fs::read_to_string(git_dir(dir).join("logs").join(name))
        .map(|s| s.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

fn dir_snapshot(dir: &Path) -> Vec<(String, u64)> {
    fn walk(base: &Path, at: &Path, out: &mut Vec<(String, u64)>) {
        for entry in std::fs::read_dir(at).unwrap().flatten() {
            let path = entry.path();
            if path.file_name().is_some_and(|n| n == ".git") {
                continue;
            }
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                out.push((
                    path.strip_prefix(base).unwrap().display().to_string(),
                    std::fs::metadata(&path).unwrap().len(),
                ));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

// ------------------------------------------------- kill between durable steps

/// The staged index becomes a commit under the owned index lock in five steps: lock, tree objects, commit object,
/// ref (with its reflog), the lock renamed over the index. A kill after each leaves a state Git accepts; the only
/// residue is the stale `index.lock` of the killed writer (before the last step), which the user removes, as with
/// Git.
#[test]
fn kill_between_the_steps_of_a_commit() {
    for stop in ["lock", "tree", "commit-object", "ref", "index"] {
        let sb = Sandbox::new(&format!("kill_commit_{stop}"));
        let dir = recipe(&sb, "r");
        write(&dir, "staged.txt", "staged\n");
        git_ok(&dir, &["add", "staged.txt"]);
        let old = head_id(&dir);
        let index_before = std::fs::read(git_dir(&dir).join("index")).unwrap();
        let log_before = reflog_lines(&dir, "refs/heads/main");
        let head_log_before = reflog_lines(&dir, "HEAD");

        kill_at(&["commit", dir.to_str().unwrap()], &["lock", "tree", "commit-object", "ref", "index"], stop);

        let fsck = git_try(&dir, &["fsck", "--strict", "--no-progress"]);
        assert!(fsck.ok(), "{stop}: fsck failed: {}", fsck.text());
        // The owned lock is held until the last step: a kill earlier leaves exactly that stale lock, which blocks
        // Git and libgit2 until it is removed and which nothing removes on its own.
        if stop == "index" {
            assert!(lock_files(&dir).is_empty(), "{stop}: residue {:?}", lock_files(&dir));
        } else {
            assert_eq!(lock_files(&dir), vec!["index.lock".to_string()], "{stop}: residue");
            let git = git_try(&dir, &["add", "staged.txt"]);
            assert!(!git.ok() && git.stderr.contains("index.lock"), "{stop}: {}", git.text());
            assert_eq!(native_stage(&dir, "staged.txt").expect_err("blocked").code(), ErrorCode::Locked);
        }
        let main = head_id(&dir);
        let state = format!(
            "kill after {stop}: main {} ; reflog entries {} -> {} (HEAD log {} -> {}); index bytes changed {}; status {:?}; fsck: {}",
            if main == old { "unchanged" } else { "moved" },
            log_before.len(),
            reflog_lines(&dir, "refs/heads/main").len(),
            head_log_before.len(),
            reflog_lines(&dir, "HEAD").len(),
            index_before != std::fs::read(git_dir(&dir).join("index")).unwrap(),
            status(&dir).trim(),
            format!("{}{}", fsck.stdout.trim(), fsck.stderr.trim()).replace('\n', " / ")
        );
        evidence("failure-injection", &state);
        let remove_stale_lock = || {
            for lock in lock_files(&dir) {
                std::fs::remove_file(git_dir(&dir).join(lock)).unwrap(); // what a user does after "File exists"
            }
        };
        match stop {
            "lock" | "tree" | "commit-object" => {
                assert_eq!(main, old, "the ref moved before its step");
                assert_eq!(reflog_lines(&dir, "refs/heads/main"), log_before);
                assert_eq!(index_before, std::fs::read(git_dir(&dir).join("index")).unwrap());
                assert_eq!(status(&dir).trim(), "A  staged.txt", "the staged change must still be staged");
                if stop == "commit-object" {
                    assert!(fsck.stdout.contains("dangling commit"), "the unreachable commit object is only dangling");
                }
                // the whole operation can simply be run again (after the stale lock is removed)
                remove_stale_lock();
                let mut probe = Probe::start(&["commit", dir.to_str().unwrap()]);
                for s in ["lock", "tree", "commit-object", "ref", "index"] {
                    probe.wait_for(&format!("STEP {s}"));
                    probe.go();
                }
                probe.finish();
                assert_ne!(head_id(&dir), old);
                assert_eq!(status(&dir).trim(), "");
            }
            "ref" => {
                assert_ne!(main, old);
                assert_eq!(reflog_lines(&dir, "refs/heads/main").len(), log_before.len() + 1);
                assert_eq!(
                    reflog_lines(&dir, "HEAD").len(),
                    head_log_before.len() + 1,
                    "HEAD's log follows the branch"
                );
                assert!(reflog_lines(&dir, "refs/heads/main").last().unwrap().ends_with("commit: probe commit"));
                assert_eq!(
                    index_before,
                    std::fs::read(git_dir(&dir).join("index")).unwrap(),
                    "index step was not reached"
                );
                assert_eq!(status(&dir).trim(), "", "the index matches the new HEAD: consistent without the last step");
                remove_stale_lock();
                assert!(native_stage(&dir, "staged.txt").is_ok(), "writes work again after the lock is gone");
            }
            _ => {
                assert_eq!(status(&dir).trim(), "");
                assert_eq!(index_tree(&dir), truth_tree(&dir));
            }
        }
    }
}

/// A switch is two steps: checkout and HEAD. Killing between them (either order) never loses a file; one order
/// leaves a state that Git itself can finish.
#[test]
fn kill_between_checkout_and_head_of_a_switch() {
    for head_first in [false, true] {
        let sb = Sandbox::new(&format!("kill_switch_{head_first}"));
        let dir = recipe(&sb, "r");
        let main_files = dir_snapshot(&dir);
        let order: [&str; 2] = if head_first { ["head", "checkout"] } else { ["checkout", "head"] };
        let mut args = vec!["switch", dir.to_str().unwrap(), "other"];
        if head_first {
            args.push("head-first");
        }
        kill_at(&args, &order, order[0]);
        let fsck = git_try(&dir, &["fsck", "--strict", "--no-progress"]);
        assert!(fsck.ok(), "fsck: {}", fsck.text());
        assert!(lock_files(&dir).is_empty(), "the lock is renamed away before the first step is reported");
        let head = git_ok(&dir, &["symbolic-ref", "HEAD"]).trim().to_string();
        let st = status(&dir);
        let recovered = git_try(&dir, &["switch", "other"]);
        evidence(
            "failure-injection",
            format!(
                "kill after the first step of a switch ({}): HEAD {head}; status {:?}; `git switch other` afterwards -> {}; status then {:?}",
                if head_first { "set_head first" } else { "checkout first" },
                st.replace('\n', " | "),
                recovered.text().replace('\n', " | "),
                status(&dir).replace('\n', " | ")
            ),
        );
        if head_first {
            assert_eq!(head, "refs/heads/other");
            assert_eq!(dir_snapshot(&dir), main_files, "files changed although the checkout step never ran");
        } else {
            assert_eq!(head, "refs/heads/main");
            assert_ne!(dir_snapshot(&dir), main_files, "the checkout step ran");
            assert!(recovered.ok(), "Git can finish a checkout-first switch: {}", recovered.text());
            assert_eq!(status(&dir).trim(), "");
        }
    }
}

/// Killing a child in the middle of repeated index writes: the index is always a whole valid file; a kill can leave
/// a stale `index.lock`, which blocks Git and libgit2 alike until it is removed (Git has the same residue when
/// killed). The app must not delete such a lock on its own.
#[test]
fn kill_during_index_writes() {
    let sb = Sandbox::new("kill_index");
    let dir = recipe(&sb, "r");
    for i in 0..3000 {
        write(&dir, &format!("bulk/d{}/f{i}.txt", i % 40), &format!("{i}\n"));
    }
    git_dated_ok(&dir, T0 + 800, &["add", "-A"]);
    git_dated_ok(&dir, T0 + 800, &["commit", "-q", "-m", "bulk"]);
    let mut stale = 0;
    let runs = 12u64;
    for run in 0..runs {
        let mut probe = Probe::start(&["index-loop", dir.to_str().unwrap()]);
        probe.wait_for("READY");
        std::thread::sleep(Duration::from_millis(15 + (run * 37) % 140));
        probe.kill();
        let index = raw(&dir);
        assert_eq!(index.checksum, Checksum::Valid, "run {run}: the index file is not whole");
        assert!(git_try(&dir, &["ls-files", "--stage"]).ok());
        let fsck = git_try(&dir, &["fsck", "--strict", "--no-progress"]);
        assert!(fsck.ok(), "run {run}: {}", fsck.text());
        let lock = git_dir(&dir).join("index.lock");
        if lock.exists() {
            stale += 1;
            let git = git_try(&dir, &["add", "toggle.txt"]);
            let native = native_stage(&dir, "toggle.txt").expect_err("a stale lock blocks libgit2");
            assert!(git.stderr.contains("index.lock"), "{}", git.text());
            assert_eq!(native.code(), ErrorCode::Locked);
        }
        // what a user does after "File exists": remove the stale lock files (libgit2's own write may also leave
        // `index.lock.lock` when it is killed inside its write)
        for stale_lock in lock_files(&dir) {
            std::fs::remove_file(git_dir(&dir).join(stale_lock)).unwrap();
        }
        assert!(native_stage(&dir, "toggle.txt").is_ok(), "run {run}: cannot write after cleanup");
    }
    evidence(
        "failure-injection",
        format!(
            "killed index writer {runs} times: the index was always valid; stale index.lock left {stale} times (Git behaves the same when killed)"
        ),
    );
}

/// A killed libgit2 transaction leaves `refs/heads/main.lock`: Git and libgit2 then refuse until it is removed.
#[test]
fn kill_while_holding_a_ref_lock() {
    let sb = Sandbox::new("kill_ref_lock");
    let dir = recipe(&sb, "r");
    let mut probe = Probe::start(&["hold-ref-lock", dir.to_str().unwrap(), "refs/heads/main"]);
    probe.wait_for("LOCKED");
    assert!(git_dir(&dir).join("refs/heads/main.lock").exists());
    let blocked = git_try(&dir, &["update-ref", "refs/heads/main", "other"]);
    assert!(!blocked.ok() && blocked.stderr.contains("main.lock"));
    probe.kill();
    let still = git_try(&dir, &["update-ref", "refs/heads/main", "other"]);
    let repo = Repository::open(&dir).unwrap();
    let old = repo.refname_to_id("refs/heads/main").unwrap();
    let native = matching(&repo, "refs/heads/main", old, true, old, "noop");
    evidence(
        "failure-injection",
        format!(
            "killed libgit2 transaction: lock residue {:?}; git update-ref -> {}; libgit2 -> {:?}",
            lock_files(&dir),
            still.text(),
            native.as_ref().map(|_| ()).map_err(describe)
        ),
    );
    assert!(!still.ok(), "a stale lock stays until removed, as with Git");
    assert!(native.is_err());
    std::fs::remove_file(git_dir(&dir).join("refs/heads/main.lock")).unwrap();
    git_ok(&dir, &["update-ref", "refs/heads/main", "other"]);
}

// ------------------------------------------------ before the final rename

/// A handle on the target without delete sharing makes the final rename fail on Windows, after libgit2 has written
/// the whole lock file: this is "just before the final rename".
#[cfg(windows)]
#[test]
fn failed_final_rename_of_the_index_and_of_a_ref() {
    use std::os::windows::fs::OpenOptionsExt;
    let sb = Sandbox::new("rename_fail");
    let dir = recipe(&sb, "r");
    write(&dir, "new.txt", "n\n");
    let index_path = git_dir(&dir).join("index");
    let before = std::fs::read(&index_path).unwrap();
    let listing = tree_listing(&dir);

    let blocker = std::fs::OpenOptions::new().read(true).share_mode(1).open(&index_path).unwrap();
    let started = Instant::now();
    let result = native_stage(&dir, "new.txt");
    let elapsed = started.elapsed();
    let error = result.expect_err("the rename onto a held file must fail");
    evidence(
        "failure-injection",
        format!(
            "index write with the target held open: {} after {elapsed:?}; index.lock left: {}",
            describe(&error),
            git_dir(&dir).join("index.lock").exists()
        ),
    );
    assert_eq!(before, std::fs::read(&index_path).unwrap(), "the index changed although the rename failed");
    assert!(!git_dir(&dir).join("index.lock").exists(), "libgit2 must remove its own lock after a failed rename");
    assert_eq!(listing, tree_listing(&dir));
    git_accepts(&dir);
    drop(blocker);
    native_stage(&dir, "new.txt").expect("works once the file is free");

    // The same for a loose ref.
    let repo = Repository::open(&dir).unwrap();
    let old = repo.refname_to_id("refs/heads/main").unwrap();
    let new = native_commit_object(&repo, old, "child", T0 + 900);
    let ref_path = git_dir(&dir).join("refs/heads/main");
    assert!(ref_path.exists(), "fixture: main must be a loose ref");
    let log_before = reflog_lines(&dir, "refs/heads/main");
    let blocker = std::fs::OpenOptions::new().read(true).share_mode(1).open(&ref_path).unwrap();
    let started = Instant::now();
    let error = matching(&repo, "refs/heads/main", new, true, old, "native: blocked").expect_err("rename must fail");
    let elapsed = started.elapsed();
    let log_after = reflog_lines(&dir, "refs/heads/main");
    evidence(
        "failure-injection",
        format!(
            "ref update with the target held open: {} after {elapsed:?}; ref unchanged {}; reflog entries {} -> {} (an entry for an update that failed: {}); lock left {:?}",
            describe(&error),
            repo.refname_to_id("refs/heads/main").unwrap() == old,
            log_before.len(),
            log_after.len(),
            log_after.len() > log_before.len(),
            lock_files(&dir)
        ),
    );
    drop(blocker);
    assert_eq!(repo.refname_to_id("refs/heads/main").unwrap(), old);
    assert!(lock_files(&dir).is_empty(), "libgit2 must remove its lock after a failed rename");
    git_accepts(&dir);
    matching(&repo, "refs/heads/main", new, true, old, "native: free").unwrap();
}

// --------------------------------------------------- waiting for a lock

/// PROTOTYPE: libgit2 never waits for a lock (Git retries refs for `core.filesRefLockTimeout`, 100 ms). The app
/// retries only the "locked" error, with a bounded budget, and gives up with the lock untouched.
pub fn retry_while_locked<T>(
    budget: Duration,
    mut op: impl FnMut() -> Result<T, git2::Error>,
) -> Result<T, git2::Error> {
    let deadline = Instant::now() + budget;
    loop {
        match op() {
            Err(e) if e.code() == ErrorCode::Locked && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20))
            }
            other => return other,
        }
    }
}

#[test]
fn libgit2_does_not_wait_but_a_bounded_retry_does() {
    let sb = Sandbox::new("wait_lock");
    let dir = recipe(&sb, "r");
    write(&dir, "new.txt", "n\n");
    let lock = take_lock(&git_dir(&dir).join("index"));

    // libgit2 alone: fails at once even though the lock goes away 300 ms later.
    let release = lock.clone();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        std::fs::remove_file(release).unwrap();
    });
    let started = Instant::now();
    let error = native_stage(&dir, "new.txt").expect_err("locked");
    let immediate = started.elapsed();
    assert_eq!(error.code(), ErrorCode::Locked);
    assert!(immediate < Duration::from_millis(250), "libgit2 waited {immediate:?}");
    releaser.join().unwrap();
    assert!(native_stage(&dir, "new.txt").is_ok());

    // With the retry: the lock is released after 300 ms, the write succeeds and is correct.
    let sb2 = Sandbox::new("wait_lock2");
    let dir2 = recipe(&sb2, "r");
    write(&dir2, "new.txt", "n\n");
    let lock2 = take_lock(&git_dir(&dir2).join("index"));
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        std::fs::remove_file(lock2).unwrap();
    });
    let started = Instant::now();
    retry_while_locked(Duration::from_secs(5), || native_stage(&dir2, "new.txt"))
        .expect("the retry waits the lock out");
    let waited = started.elapsed();
    releaser.join().unwrap();
    assert!(waited >= Duration::from_millis(250));
    assert!(raw(&dir2).logical().iter().any(|l| l.ends_with("new.txt")));
    git_accepts(&dir2);

    // A stale lock: the retry gives up within its budget, the lock and the repository are untouched.
    let sb3 = Sandbox::new("wait_lock3");
    let dir3 = recipe(&sb3, "r");
    write(&dir3, "new.txt", "n\n");
    let lock3 = take_lock(&git_dir(&dir3).join("index"));
    let before = std::fs::read(git_dir(&dir3).join("index")).unwrap();
    let started = Instant::now();
    let error =
        retry_while_locked(Duration::from_millis(600), || native_stage(&dir3, "new.txt")).expect_err("stale lock");
    let gave_up = started.elapsed();
    assert_eq!(error.code(), ErrorCode::Locked);
    assert!(gave_up >= Duration::from_millis(550) && gave_up < Duration::from_secs(3), "gave up after {gave_up:?}");
    assert!(lock3.exists());
    assert_eq!(before, std::fs::read(git_dir(&dir3).join("index")).unwrap());
    evidence(
        "failure-injection",
        format!(
            "lock wait: libgit2 failed after {immediate:?} (lock released at 300 ms, no retry); bounded retry succeeded after {waited:?}; stale lock: gave up after {gave_up:?}, lock and index untouched"
        ),
    );
}

// ------------------------------------------------------- after the preflight

struct Snapshot {
    head: git2::Oid,
    index: [u8; 20],
}

fn snapshot(repo: &Repository) -> Snapshot {
    Snapshot {
        head: repo.refname_to_id("HEAD").unwrap(),
        index: sha1(&std::fs::read(repo.path().join("index")).unwrap_or_default()),
    }
}

/// PROTOTYPE: preflight, then lock, then re-validate under the lock, then write. A change between the preflight
/// and the lock aborts the operation before anything is written.
fn stage_checked(dir: &Path, relative: &str, preflight: &Snapshot) -> Result<(), String> {
    let mut txn = IndexTxn::begin(dir).map_err(|e| format!("lock: {}", describe(&e)))?;
    let now = snapshot(&txn.repo);
    if now.head != preflight.head || now.index != preflight.index {
        return Err("changed since the preflight".into());
    }
    txn.stage(relative).map_err(|e| describe(&e))?;
    txn.commit().map_err(|e| describe(&e))
}

#[test]
fn a_change_between_preflight_and_write_aborts_the_operation() {
    let sb = Sandbox::new("stale_preflight");
    let dir = recipe(&sb, "r");
    write(&dir, "mine.txt", "m\n");
    write(&dir, "theirs.txt", "t\n");
    let repo = Repository::open(&dir).unwrap();
    let preflight = snapshot(&repo);
    git_ok(&dir, &["add", "theirs.txt"]);
    let before = std::fs::read(git_dir(&dir).join("index")).unwrap();
    let error = stage_checked(&dir, "mine.txt", &preflight).expect_err("must detect the competing change");
    assert_eq!(error, "changed since the preflight");
    assert_eq!(before, std::fs::read(git_dir(&dir).join("index")).unwrap(), "nothing may be written");
    assert!(lock_files(&dir).is_empty(), "the guard must release the lock when the check fails");
    // a fresh preflight succeeds and keeps both
    stage_checked(&dir, "mine.txt", &snapshot(&Repository::open(&dir).unwrap())).unwrap();
    let logical = raw(&dir).logical();
    assert!(logical.iter().any(|l| l.ends_with("theirs.txt")) && logical.iter().any(|l| l.ends_with("mine.txt")));
    git_accepts(&dir);
    evidence(
        "failure-injection",
        "preflight then change then lock: the under-lock re-validation aborted with nothing written and no lock left",
    );
}
