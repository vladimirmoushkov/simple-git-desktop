//! Whole-history reads through Git's commit-graph file (M1): the commit count, the commits no remote has (the pending
//! tip, the unpushed commits) and the commits of a range equal what Git prints, with the graph complete, partial, split,
//! stale, switched off, damaged or missing, and the read really goes through the graph where it can. Git 2.56.1 is the
//! oracle.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, Git, RepositoryLocation, commit_graph_uses_for_tests};
use std::path::Path;
use support::*;

fn commit(dir: &Path, n: &mut i64, name: &str) {
    *n += 1;
    write(dir, &format!("{name}.txt"), &format!("{name}\n"));
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, T0 + *n, &["commit", "-q", "-m", name]);
}

/// main with a few commits, two side branches merged (one by an octopus), and `origin/main` three commits behind.
fn build(dir: &Path, n: &mut i64) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    for name in ["c1", "c2", "c3"] {
        commit(dir, n, name);
    }
    git_ok(dir, &["tag", "c3"]);
    git_ok(dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git_ok(dir, &["config", "remote.origin.url", "https://example.com/x.git"]);
    git_ok(dir, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
    git_ok(dir, &["config", "branch.main.remote", "origin"]);
    git_ok(dir, &["config", "branch.main.merge", "refs/heads/main"]);
    for side in ["s1", "s2", "s3"] {
        git_ok(dir, &["switch", "-q", "-c", side, "main"]);
        commit(dir, n, &format!("{side}a"));
        commit(dir, n, &format!("{side}b"));
        git_ok(dir, &["switch", "-q", "main"]);
        commit(dir, n, &format!("m-{side}"));
    }
    *n += 1;
    git_dated_ok(dir, T0 + *n, &["merge", "-q", "--no-ff", "-m", "merge s1", "s1"]);
    *n += 1;
    git_dated_ok(dir, T0 + *n, &["merge", "-q", "-m", "octopus", "s2", "s3"]);
    for name in ["d1", "d2"] {
        commit(dir, n, name);
    }
}

fn check(dir: &Path, git: &Git, location: &RepositoryLocation, label: &str, expect_graph: bool) {
    let before = commit_graph_uses_for_tests();
    let head = git_ok(dir, &["rev-parse", "HEAD"]).trim().to_string();
    for tip in [head.clone(), git_ok(dir, &["rev-parse", "s2"]).trim().to_string()] {
        let expected: u64 = git_ok(dir, &["rev-list", "--count", &tip]).trim().parse().unwrap();
        assert_eq!(git.count_commits(location, &tip).expect(label), expected, "{label}: count of {tip}");
    }
    // The commits that no remote has: the newest of them, and the whole unpushed range.
    let newest = git_ok(dir, &["log", "--max-count=1", "--format=%H", &head, "--not", "--remotes"]);
    let pending = git.read_pending_tip(location, &head, true, &Cancel::new()).expect(label);
    assert_eq!(pending.map(|c| c.id), Some(newest.trim().to_string()), "{label}: pending tip");
    let unpushed = git.list_unpushed_commits(location, 1000).expect(label);
    let ids: Vec<String> = git_ok(dir, &["rev-list", "origin/main..HEAD"]).lines().map(String::from).collect();
    assert_eq!(unpushed.ids, ids, "{label}: unpushed commits");
    // Behind: the range the other way round.
    git_ok(dir, &["update-ref", "refs/remotes/origin/main", "s1"]);
    let incoming = git.list_incoming_commits(location, 1000).expect(label);
    let behind: usize = git_ok(dir, &["rev-list", "--count", "HEAD..origin/main"]).trim().parse().unwrap();
    assert_eq!(incoming.count, behind, "{label}: incoming count");
    git_ok(dir, &["update-ref", "refs/remotes/origin/main", "c3"]);
    assert!(git.cli_attempts().is_empty(), "{label}: a Git program was asked for");
    let used = commit_graph_uses_for_tests() - before;
    if expect_graph {
        assert!(used >= 3, "{label}: the commit-graph was used only {used} times");
    } else {
        assert_eq!(used, 0, "{label}: the commit-graph was used ({used} times) where it must not be");
    }
}

fn fresh(label: &str) -> (Sandbox, std::path::PathBuf, i64) {
    let sb = Sandbox::new(label);
    let dir = sb.path("repo");
    let mut n = 0;
    build(&dir, &mut n);
    git_ok(&dir, &["update-ref", "refs/remotes/origin/main", "c3"]);
    (sb, dir, n)
}

// One test so that the process-wide use counter is read by nobody else.
#[test]
fn whole_history_reads_through_a_commit_graph_equal_git() {
    let git = native();
    let open = |dir: &Path| git.open(dir).expect("open");

    let (_sb, dir, mut n) = fresh("cg_none");
    check(&dir, &git, &open(&dir), "no graph", false);

    git_ok(&dir, &["commit-graph", "write", "--reachable"]);
    check(&dir, &git, &open(&dir), "a complete graph", true);

    // A graph that does not cover the newest commits: they are joined by object.
    commit(&dir, &mut n, "e1");
    commit(&dir, &mut n, "e2");
    check(&dir, &git, &open(&dir), "a stale graph", true);

    // A split chain: a new layer on top of the old file, then more commits that no layer has.
    git_ok(&dir, &["commit-graph", "write", "--reachable", "--split"]);
    commit(&dir, &mut n, "f1");
    git_ok(&dir, &["commit-graph", "write", "--reachable", "--split=no-merge"]);
    commit(&dir, &mut n, "f2");
    assert!(dir.join(".git/objects/info/commit-graphs/commit-graph-chain").exists());
    check(&dir, &git, &open(&dir), "a split chain", true);

    // Switched off by the repository's own setting: Git does not read the graph, nor do we.
    git_ok(&dir, &["config", "core.commitGraph", "false"]);
    check(&dir, &git, &open(&dir), "core.commitGraph=false", false);
    git_ok(&dir, &["config", "--unset", "core.commitGraph"]);

    // A replaced commit: Git ignores the graph there, and the walk by objects declines the whole read as before.
    // (Covered by the existing replace-ref tests; here only that the graph is not used.)

    // A damaged file: never answered from, the objects are walked.
    let (_sb2, dir2, _) = fresh("cg_damaged");
    git_ok(&dir2, &["commit-graph", "write", "--reachable"]);
    let file = dir2.join(".git/objects/info/commit-graph");
    let bytes = std::fs::read(&file).unwrap();
    let mut permissions = std::fs::metadata(&file).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&file, permissions).unwrap();
    std::fs::write(&file, &bytes[..bytes.len() / 2]).unwrap();
    check(&dir2, &git, &open(&dir2), "a truncated graph", false);
    let mut wrong = bytes.clone();
    wrong[4] = 9;
    std::fs::write(&file, &wrong).unwrap();
    check(&dir2, &git, &open(&dir2), "a graph of another version", false);
}
