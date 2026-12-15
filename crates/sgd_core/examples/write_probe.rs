//! A child process that performs libgit2 writes in steps and tells its parent where it is, so the failure-injection
//! tests of `tests/native_write_safety.rs` can kill it between two durable steps. It is a test tool, not product code.
//!
//! Every mode prints `STEP <name>` (flushed) when a step is durable and then waits for a line on stdin ("go") before
//! the next one. The parent kills the process at the step it wants to test.
//!
//! Modes (all take the repository path first):
//! - `commit <repo>`: the staged index becomes a commit, all under the owned index lock (`index_txn.rs`): `lock`
//!   (index.lock taken, index read under it), `tree` (tree objects written), `commit-object`, `ref`
//!   (`refs/heads/main` moved with the old value checked, reflog written), `index` (lock renamed over the index).
//! - `switch <repo> <branch> [head-first]`: `checkout` (`checkout_tree` under the owned lock, then the lock is
//!   renamed) then `head` (`set_head`), or the reverse.
//! - `index-loop <repo>`: stages and unstages one file forever through the owned lock, printing `READY` first.
//! - `hold-ref-lock <repo> <ref>`: locks the ref through a libgit2 transaction and prints `LOCKED`.

#[path = "../tests/native_write/index_txn.rs"]
mod index_txn;

use git2::{Repository, Signature, Time};
use index_txn::IndexTxn;
use std::io::{BufRead, Write};
use std::path::Path;

fn step(name: &str) {
    println!("STEP {name}");
    std::io::stdout().flush().unwrap();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("");
    let dir = Path::new(args.get(2).expect("repository path"));
    let repo = Repository::open(dir).expect("open the repository");
    match mode {
        "commit" => commit(dir),
        "switch" => switch(&repo, dir, args.get(3).expect("branch"), args.get(4).is_some_and(|a| a == "head-first")),
        "index-loop" => index_loop(dir),
        "hold-ref-lock" => {
            let mut tx = repo.transaction().expect("transaction");
            tx.lock_ref(args.get(3).expect("reference")).expect("lock the reference");
            println!("LOCKED");
            std::io::stdout().flush().unwrap();
            let mut line = String::new();
            std::io::stdin().lock().read_line(&mut line).unwrap();
        }
        other => panic!("unknown mode {other}"),
    }
}

fn commit(dir: &Path) {
    let mut txn = IndexTxn::begin(dir).expect("take the index lock");
    step("lock");
    let signature = Signature::new("Probe Committer", "probe@example.com", &Time::new(1_700_001_000, 0)).unwrap();
    let head = txn.repo.head().unwrap().peel_to_commit().unwrap();
    let tree_id = txn.index.write_tree().unwrap();
    step("tree");
    let tree = txn.repo.find_tree(tree_id).unwrap();
    let commit = txn.repo.commit(None, &signature, &signature, "probe commit", &tree, &[&head]).unwrap();
    step("commit-object");
    let name = txn.repo.head().unwrap().name().unwrap().to_string();
    txn.repo.reference_matching(&name, commit, true, head.id(), "commit: probe commit").unwrap();
    step("ref");
    drop(tree);
    drop(head);
    txn.commit().unwrap();
    step("index");
}

fn switch(repo: &Repository, dir: &Path, branch: &str, head_first: bool) {
    let full = format!("refs/heads/{branch}");
    let checkout = || {
        // safe checkout of the target tree on the locked copy of the index, then the lock becomes the index
        let txn = IndexTxn::begin(dir).expect("take the index lock");
        let target = txn.repo.find_reference(&full).unwrap().peel_to_commit().unwrap();
        let mut options = git2::build::CheckoutBuilder::new();
        options.safe();
        txn.repo.checkout_tree(target.as_object(), Some(&mut options)).unwrap();
        drop(target);
        txn.commit().unwrap();
    };
    if head_first {
        repo.set_head(&full).unwrap();
        step("head");
        checkout();
        step("checkout");
    } else {
        checkout();
        step("checkout");
        repo.set_head(&full).unwrap();
        step("head");
    }
}

fn index_loop(dir: &Path) {
    std::fs::write(dir.join("toggle.txt"), "toggle\n").unwrap();
    println!("READY");
    std::io::stdout().flush().unwrap();
    let budget = std::time::Duration::from_secs(5);
    loop {
        let mut txn = IndexTxn::begin_retry(dir, budget).unwrap();
        txn.stage("toggle.txt").unwrap();
        txn.commit().unwrap();
        let mut txn = IndexTxn::begin_retry(dir, budget).unwrap();
        txn.stage_delete("toggle.txt").unwrap();
        txn.commit().unwrap();
    }
}
