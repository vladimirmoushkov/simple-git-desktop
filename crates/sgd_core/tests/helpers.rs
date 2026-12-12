//! Long-lived helper processes: they stop when a repository is closed or its `Git` dropped, never lock the index, and
//! never stand in the way of a worktree removal. Port of `HelperTests.cs`.
//!
//! The Rust app has one helper kind, `git diff-tree --stdin` for commit file lists; C#'s cat-file helper is replaced
//! by in-process blob reads, so its byte-stream cancellation test has no counterpart here. The running count is one
//! number for the whole process, so these tests run one at a time (C#: a non-parallel collection).

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, ReadOptions, ReadRoute};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn wait_until(condition: impl Fn() -> bool, limit: Duration) -> bool {
    let started = Instant::now();
    while !condition() {
        if started.elapsed() > limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

#[test]
fn helpers_stop_on_close_and_drop_and_never_lock_the_index() {
    let _serial = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let sandbox = Sandbox::new("helpers_stop_on_close_and_drop");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    let tip = sandbox.commit(&repo, "a");
    let git = common::git();
    git.set_read_options(ReadOptions { commit_files: ReadRoute::Helper, ..ReadOptions::default() });
    let location = git.open(&repo).unwrap();
    let before = Git::helpers_running();
    git.warm_up(&location);
    assert_eq!(git.helpers_started(), 1);
    assert_eq!(Git::helpers_running(), before + 1);

    // Helpers run with GIT_OPTIONAL_LOCKS=0 and never write: Git can take the index lock meanwhile.
    sandbox.write(&repo, "a.txt", "b\n");
    run(&repo, &["add", "a.txt"]);
    assert!(!repo.join(".git").join("index.lock").exists());

    git.close_repository(&location);
    assert_eq!(Git::helpers_running(), before);
    git.commit_files(&location, &tip, None).unwrap();
    assert_eq!(git.last_route("commit_files"), Some("helper"));
    assert_eq!(git.helpers_started(), 2, "restarted on demand after close");
    drop(git);
    // Dropping waits for the helpers to exit; a busy machine may take a while for the last one.
    assert!(wait_until(|| Git::helpers_running() == before, Duration::from_secs(15)), "{}", Git::helpers_running());
}

#[test]
fn a_write_through_the_library_releases_helpers_first() {
    let _serial = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let sandbox = Sandbox::new("a_write_releases_helpers_first");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "a");
    let git = common::git();
    let location = git.open(&repo).unwrap();
    git.warm_up(&location);
    assert!(git.helpers_started() >= 1);
    let linked = sandbox.path(&["linked"]);
    git.add_worktree(&location, &linked, "feature", Some("main"), None, &Cancel::new()).unwrap();
    let worktree =
        git.worktrees(&location).unwrap().into_iter().find(|w| w.branch.as_deref() == Some("feature")).unwrap();
    git.warm_up(&git.open(&linked).unwrap());
    // Removing a linked worktree works although helpers were running for it.
    git.remove_worktree(&location, &worktree).unwrap();
    assert!(!linked.exists());
}

#[test]
fn removing_a_worktree_finishes_while_a_reader_still_holds_its_entry() {
    let _serial = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let sandbox = Sandbox::new("removing_a_worktree_finishes_while_a_reader_holds");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "a");
    let git = common::git();
    let location = git.open(&repo).unwrap();
    let linked = sandbox.path(&["held"]);
    git.add_worktree(&location, &linked, "held", Some("main"), None, &Cancel::new()).unwrap();
    // Another worktree whose folder is unavailable (a drive that is not connected): finishing the removal must not
    // drop it, as a repository-wide prune would.
    let away = sandbox.path(&["away"]);
    git.add_worktree(&location, &away, "away", Some("main"), None, &Cancel::new()).unwrap();
    std::fs::rename(&away, sandbox.path(&["away-unplugged"])).unwrap();
    let worktree = git.worktrees(&location).unwrap().into_iter().find(|w| w.branch.as_deref() == Some("held")).unwrap();
    // A reader with a file of the worktree's entry open (sharing reads only, as .NET's FileShare.Read). Windows
    // refuses to delete the entry until it closes, so Git removes the working folder and then fails; the removal is
    // finished once the reader is done. It closes on a thread of its own, at a set time.
    let entry_file = repo.join(".git").join("worktrees").join("held").join("HEAD");
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0x1); // FILE_SHARE_READ
    }
    let reader = options.open(&entry_file).unwrap();
    let closer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(600));
        drop(reader);
    });
    git.remove_worktree(&location, &worktree).unwrap();
    closer.join().unwrap();
    assert!(!linked.exists());
    assert!(!repo.join(".git").join("worktrees").join("held").exists());
    let left = git.worktrees(&location).unwrap();
    assert!(!left.iter().any(|w| w.branch.as_deref() == Some("held")));
    assert!(left.iter().any(|w| w.branch.as_deref() == Some("away")));
    assert!(repo.join(".git").join("worktrees").join("away").exists());
}
