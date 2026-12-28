//! How often one operation opens the repository. Each opening reads and parses the settings of all branches: with 2,000 of
//! them some milliseconds, several times what the rest of the operation takes. The numbers may only go down, and they do not
//! depend on how many files there are: a thread opens the store of the objects and nothing else.
//!
//! One test, because the counter is the process's.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::*;
use std::path::Path;
use support::*;

/// So many files that they are written, read and hashed by several threads.
const MANY: usize = 200;

/// The repositories and the single configuration files that an operation opens.
const ALLOWED: &[(&str, (usize, usize))] = &[
    ("status", (0, 0)),
    ("create a branch", (1, 0)),
    ("status after a write", (2, 0)),
    ("delete a branch", (1, 0)),
    ("switch, 1 file", (1, 0)),
    ("switch, many files", (1, 0)),
    ("stage, 1 file", (2, 0)),
    ("unstage, 1 file", (1, 0)),
    ("commit, 1 file", (1, 0)),
    ("stage, many files", (2, 0)),
    ("unstage, many files", (1, 0)),
    ("commit, many files", (1, 0)),
    ("merge", (1, 0)),
    ("pick a commit", (1, 0)),
    ("undo a commit", (1, 0)),
    ("stash", (2, 0)),
];

fn files(at: &Path, count: usize, text: &str) {
    for n in 0..count {
        write(at, &format!("d{}/f{n}.txt", n % 20), &format!("{text} {n}\n"));
    }
}

fn commit_all(at: &Path, message: &str) {
    git_ok(at, &["add", "-A"]);
    git_dated_ok(at, T0, &["commit", "-q", "-m", message]);
}

#[test]
fn an_operation_opens_the_repository_no_more_often_than_it_did() {
    let sandbox = Sandbox::new("openings");
    let at = sandbox.path("repo");
    std::fs::create_dir_all(&at).unwrap();
    git_ok(&at, &["init", "-q", "--initial-branch=main"]);
    files(&at, 2 * MANY, "base");
    commit_all(&at, "base");
    for (branch, count) in [("one", 1), ("many", MANY)] {
        git_ok(&at, &["switch", "-q", "-c", branch, "main"]);
        files(&at, count, branch);
        commit_all(&at, branch);
    }
    git_ok(&at, &["switch", "-q", "-c", "beside", "main"]);
    write(&at, "beside.txt", "beside\n");
    commit_all(&at, "beside");
    git_ok(&at, &["switch", "-q", "main"]);

    let (git, here, cancel) = (native_dated(T0 + 100), location(&at), Cancel::new());
    // (as many threads on every machine, however busy it is)
    sgd_core::native_write::worktree_writer::set_workers(Some(4));
    let mut found = Vec::new();
    let mut count = |what: &'static str, operation: &mut dyn FnMut()| {
        git.status(&here).unwrap();
        let before = git2::openings();
        operation();
        let after = git2::openings();
        found.push((what, (after.0 - before.0, after.1 - before.1)));
    };
    let changes = || git.status(&here).unwrap().changes;
    let tip = |branch: &str| branch_id(&at, branch).unwrap();

    count("status", &mut || drop(git.status(&here).unwrap()));
    count("create a branch", &mut || git.create_branch(&here, "new").unwrap());
    count("status after a write", &mut || {
        git.create_branch(&here, "other").unwrap();
        git.status(&here).unwrap();
    });
    count("delete a branch", &mut || git.delete_branch(&here, "new").unwrap());
    for (what, branch) in [("switch, 1 file", "one"), ("switch, many files", "many")] {
        count(what, &mut || git.switch(&here, branch, None, &cancel).unwrap());
        git.switch(&here, "main", None, &cancel).unwrap();
    }
    for (many, names) in [
        (1, ["stage, 1 file", "unstage, 1 file", "commit, 1 file"]),
        (MANY, ["stage, many files", "unstage, many files", "commit, many files"]),
    ] {
        files(&at, many, "changed");
        let changed = changes();
        assert_eq!(changed.len(), many);
        count(names[0], &mut || git.stage(&here, &changed).unwrap());
        let staged = changes();
        count(names[1], &mut || git.unstage(&here, &staged).unwrap());
        git.stage(&here, &changed).unwrap();
        count(names[2], &mut || git.commit(&here, "changed", None, None, &cancel).unwrap());
        git_ok(&at, &["reset", "-q", "--hard", "HEAD~1"]);
    }
    let main = tip("main");
    count("merge", &mut || {
        // (`one` is not contained in it, so that this is a real merge)
        git_dated_ok(&at, T0, &["commit", "-q", "--allow-empty", "-m", "own"]);
        git.merge_branch(&here, "main", &tip("main"), "many", None, &cancel).unwrap();
    });
    git_ok(&at, &["reset", "-q", "--hard", &main]);
    count("pick a commit", &mut || {
        git.cherry_pick(&here, &[tip("beside")], &CherryPickOptions::default(), None, &cancel).unwrap();
    });
    count("undo a commit", &mut || drop(git.undo_commit(&here, "main", &tip("main")).unwrap()));
    count("stash", &mut || drop(git.stash(&here, Some("a stash"), true, &cancel).unwrap()));
    git_ok(&at, &["stash", "list"]);

    sgd_core::native_write::worktree_writer::set_workers(None);
    for (what, opened) in &found {
        println!("    (\"{what}\", {opened:?}),");
    }
    assert_eq!(found.len(), ALLOWED.len());
    for ((what, opened), (named, allowed)) in found.iter().zip(ALLOWED) {
        assert_eq!(what, named);
        assert!(opened.0 <= allowed.0 && opened.1 <= allowed.1, "{what}: {opened:?}, where {allowed:?} was enough");
        // (counted on one system)
        assert!(
            opened == allowed || !cfg!(target_os = "linux"),
            "{what}: write the new number into the list, {opened:?}"
        );
    }
}
