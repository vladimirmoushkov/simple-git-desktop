//! G2 test gaps: a real cancel in the middle of a switch, and index flags that must survive a write.

use super::g2_common::*;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{CommitRequest, commit, switch_branch};

#[test]
fn a_cancel_while_the_announcing_hook_runs_leaves_the_repository_as_it_was() {
    let sb = Sandbox::new("g2_cancel");
    let pair = Pair::new(&sb);
    let beat = sb.path("beat.txt");
    // the hook announces the ref update before any file changes, and runs until it is killed (or for a minute)
    install_hook(
        &pair.native,
        "reference-transaction",
        &format!(
            "[ \"$1\" = prepared ] || exit 0\nn=0\n\
             while [ $n -lt 300 ]; do n=$((n+1)); echo beat > \"{}\"; sleep 0.2; done\nexit 1",
            beat.display().to_string().replace('\\', "/")
        ),
    );
    let before = snapshot(&pair.native);
    let cancel = Cancel::new();
    let trigger = cancel.clone();
    let waited = beat.clone();
    let canceller = std::thread::spawn(move || {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !waited.exists() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        trigger.cancel();
    });
    let error = switch_branch(&native(), &pair.location(), "other", &cancel).expect_err("cancelled");
    canceller.join().unwrap();
    assert!(sgd_core::is_cancelled(&error), "{error}");
    assert!(!pair.native.join("c.txt").exists(), "no file of the other branch may be written");
    assert_eq!(snapshot(&pair.native), before, "a cancel in the middle changes nothing");
    assert_eq!(lock_files(&pair.native), Vec::<String>::new(), "no lock is left behind");
}

#[test]
fn assume_unchanged_and_skip_worktree_flags_survive_a_switch_and_a_commit() {
    let sb = Sandbox::new("g2_flags");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["update-index", "--assume-unchanged", "b.txt"]);
        git_ok(d, &["update-index", "--skip-worktree", "a.txt"]);
    });
    git_ok(&pair.git, &["switch", "-q", "other"]);
    switch_branch(&native(), &pair.location(), "other", &Cancel::new()).expect("switch");
    assert_same("flags across a switch", &pair);
    assert!(git_ok(&pair.native, &["ls-files", "-v"]).contains("h b.txt"), "assume-unchanged survives");
    pair.both(|d| {
        write(d, "n.txt", "n\n");
        git_ok(d, &["add", "n.txt"]);
    });
    git_dated_ok(&pair.git, T0 + 1200, &["commit", "-q", "-m", "n"]);
    let request = CommitRequest { message: "n".into(), default_identity: None };
    commit(&native_dated(T0 + 1200), &pair.location(), &request, &Cancel::new()).expect("commit");
    assert_same("flags across a commit", &pair);
}
