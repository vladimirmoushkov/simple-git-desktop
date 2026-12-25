//! A commit looks at the object of each staged file before it writes a tree: one that is missing or no blob refuses the commit.
//! Of many files several threads look at them; the answer is the same. (Git 2.56.1 refuses a missing one too, and commits one of
//! another type, a tree that `git fsck` then reports.)

mod common;

use common::{Sandbox, run};
use sgd_core::native_write::set_failpoint;
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

fn name(number: usize) -> String {
    format!("d{:02}/f{number:04}.txt", number / 40)
}

/// `count` files are staged after a first commit, each a loose object.
fn repository(sandbox: &Sandbox, count: usize) -> PathBuf {
    let folder = sandbox.init("repository");
    run(&folder, &["config", "gc.auto", "0"]);
    sandbox.write(&folder, "first.txt", "first\n");
    sandbox.commit(&folder, "first");
    for number in 0..count {
        sandbox.write(&folder, &name(number), &format!("file {number}\n"));
    }
    run(&folder, &["add", "-A"]);
    folder
}

fn commit(folder: &Path, cancel: &Cancel) -> anyhow::Result<()> {
    common::git_executable(); // the shared test environment is in place first
    let git: Git = common::native([]);
    git.commit(&git.open(folder)?, "made", None, None, cancel).map(drop)
}

/// HEAD, the staged files, and every object that can be read.
fn state(folder: &Path) -> [String; 3] {
    let objects = run(folder, &["cat-file", "--batch-all-objects", "--batch-check=%(objectname)"]);
    [run(folder, &["rev-parse", "HEAD"]), run(folder, &["ls-files", "-s"]), objects]
}

fn no_lock(folder: &Path) {
    for lock in ["HEAD.lock", "index.lock", "refs/heads/main.lock"] {
        assert!(!folder.join(".git").join(lock).exists(), "{lock}");
    }
}

#[test]
fn a_commit_with_an_object_that_is_missing_or_no_blob_is_refused_and_writes_nothing() {
    for count in [5, 900] {
        for at in [0, count / 2, count - 1] {
            for kind in ["missing", "a tree", "a commit"] {
                let sandbox = Sandbox::new("commit_objects");
                let folder = repository(&sandbox, count);
                let id = run(&folder, &["rev-parse", &format!(":{}", name(at))]);
                if kind == "missing" {
                    let (short, rest) = id.trim().split_at(2);
                    std::fs::remove_file(folder.join(".git").join("objects").join(short).join(rest)).unwrap();
                } else {
                    let other = run(&folder, &["rev-parse", if kind == "a tree" { "HEAD^{tree}" } else { "HEAD" }]);
                    let entry = format!("100644,{},{}", other.trim(), name(at));
                    run(&folder, &["update-index", "--cacheinfo", &entry]);
                }
                let before = state(&folder);
                let said = commit(&folder, &Cancel::new()).expect_err(kind);
                assert_eq!(state(&folder), before, "{count} files, {at}, {kind}: {said:#}");
                assert!(format!("{said:#}").contains(&format!("for '{}'", name(at))), "{said:#}");
                no_lock(&folder);
            }
        }
    }
}

#[test]
fn a_cancel_during_the_look_at_the_objects_ends_the_commit_with_nothing_written() {
    let sandbox = Sandbox::new("commit_objects_cancel");
    let folder = repository(&sandbox, 900);
    let before = state(&folder);
    let (cancel, looks) = (Cancel::new(), std::rc::Rc::new(std::cell::Cell::new(0)));
    let (theirs, seen) = (cancel.clone(), looks.clone());
    set_failpoint(Some(Box::new(move |step| {
        seen.set(seen.get() + usize::from(step == "tree:object"));
        if seen.get() == 300 {
            theirs.cancel();
        }
        None
    })));
    let ended = commit(&folder, &cancel);
    set_failpoint(None);
    assert!(sgd_core::is_cancelled(&ended.expect_err("cancelled")));
    assert!((300..900).contains(&looks.get()), "the look went on: {}", looks.get());
    assert_eq!(state(&folder), before);
    no_lock(&folder);

    commit(&folder, &Cancel::new()).unwrap();
    assert_eq!(run(&folder, &["status", "--porcelain"]), "");
    let tree = run(&folder, &["rev-parse", "HEAD^{tree}"]);
    assert_eq!(tree, run(&folder, &["write-tree"]));
    run(&folder, &["fsck", "--strict"]);
}
