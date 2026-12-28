//! `list_unpushed_commits` must equal `git rev-list @{upstream}..HEAD`. Port of `UnpushedTests.cs`.

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, UNPUSHED_COMMIT_LIMIT, UnpushedCommits};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn expected(repo: &Path, max: Option<usize>) -> Vec<String> {
    let count = max.map(|count| format!("--max-count={count}"));
    let mut args = vec!["rev-list"];
    if let Some(count) = &count {
        args.push(count);
    }
    args.extend(["@{upstream}..HEAD", "--"]);
    run(repo, &args).lines().filter(|l| !l.is_empty()).map(str::to_string).collect()
}

/// A clone tracking origin/main, with `published` commits pushed.
fn setup(sandbox: &Sandbox, published: usize) -> (PathBuf, PathBuf) {
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", &remote.to_string_lossy()]);
    let local = sandbox.init("local");
    for index in 0..published {
        sandbox.write(&local, "base.txt", &format!("{index}\n"));
        sandbox.commit(&local, &format!("published {index}"));
    }
    run(&local, &["remote", "add", "origin", &remote.to_string_lossy()]);
    run(&local, &["push", "--quiet", "-u", "origin", "main"]);
    (remote, local)
}

fn read(git: &Git, repo: &Path, limit: usize) -> Arc<UnpushedCommits> {
    git.list_unpushed_commits(&git.open(repo).unwrap(), limit).unwrap()
}

#[test]
fn a_linear_branch_ahead_by_three() {
    let sandbox = Sandbox::new("a_linear_branch_ahead_by_three");
    let (_, local) = setup(&sandbox, 2);
    for index in 0..3 {
        sandbox.write(&local, "a.txt", &format!("{index}\n"));
        sandbox.commit(&local, &format!("local {index}"));
    }
    let git = common::native([]);
    let result = read(&git, &local, UNPUSHED_COMMIT_LIMIT);
    assert_eq!(result.ids, expected(&local, None));
    assert_eq!(result.ids.len(), 3);
    assert!(!result.truncated);
}

#[test]
fn a_merge_brings_its_side_commits() {
    let sandbox = Sandbox::new("a_merge_brings_its_side_commits");
    let (_, local) = setup(&sandbox, 2);
    run(&local, &["checkout", "--quiet", "-b", "side"]);
    sandbox.write(&local, "side.txt", "1\n");
    sandbox.commit(&local, "side 1");
    sandbox.write(&local, "side.txt", "2\n");
    sandbox.commit(&local, "side 2");
    run(&local, &["checkout", "--quiet", "main"]);
    sandbox.write(&local, "main.txt", "m\n");
    sandbox.commit(&local, "main");
    run(&local, &["merge", "--quiet", "--no-edit", "side"]);
    let git = common::native([]);
    let result = read(&git, &local, UNPUSHED_COMMIT_LIMIT);
    assert_eq!(result.ids, expected(&local, None));
    assert_eq!(result.ids.len(), 4); // merge, main, side 2, side 1
}

#[test]
fn no_upstream_detached_and_unborn_are_empty() {
    let sandbox = Sandbox::new("no_upstream_detached_and_unborn_are_empty");
    let git = common::native([]);
    let unborn = sandbox.init("unborn");
    assert_eq!(*read(&git, &unborn, UNPUSHED_COMMIT_LIMIT), UnpushedCommits::default());
    sandbox.write(&unborn, "a.txt", "a\n");
    sandbox.commit(&unborn, "initial");
    assert_eq!(*read(&git, &unborn, UNPUSHED_COMMIT_LIMIT), UnpushedCommits::default()); // no upstream
    run(&unborn, &["remote", "add", "origin", "https://example.invalid/never-fetched.git"]);
    run(&unborn, &["config", "branch.main.remote", "origin"]);
    run(&unborn, &["config", "branch.main.merge", "refs/heads/main"]);
    assert_eq!(*read(&git, &unborn, UNPUSHED_COMMIT_LIMIT), UnpushedCommits::default()); // upstream ref missing
    let (_, local) = setup(&sandbox, 2);
    run(&local, &["checkout", "--quiet", "--detach"]);
    assert_eq!(*read(&git, &local, UNPUSHED_COMMIT_LIMIT), UnpushedCommits::default());
}

#[test]
fn a_diverged_branch_lists_only_its_own_commits() {
    let sandbox = Sandbox::new("a_diverged_branch_lists_only_its_own_commits");
    let (remote, local) = setup(&sandbox, 2);
    let other = sandbox.path(&["other"]);
    run(&sandbox.root, &["clone", "--quiet", &remote.to_string_lossy(), &other.to_string_lossy()]);
    for index in 0..3 {
        sandbox.write(&other, "other.txt", &format!("{index}\n"));
        sandbox.commit(&other, &format!("remote {index}"));
    }
    run(&other, &["push", "--quiet", "origin", "main"]);
    for index in 0..2 {
        sandbox.write(&local, "local.txt", &format!("{index}\n"));
        sandbox.commit(&local, &format!("local {index}"));
    }
    run(&local, &["fetch", "--quiet"]);
    let git = common::native([]);
    let location = git.open(&local).unwrap();
    let status = git.status(&location).unwrap();
    assert_eq!((status.ahead, status.behind), (2, 3));
    let result = git.list_unpushed_commits(&location, UNPUSHED_COMMIT_LIMIT).unwrap();
    assert_eq!(result.ids, expected(&local, None));
    assert_eq!(result.ids.len(), 2);
}

#[test]
fn more_commits_than_the_cap_are_truncated_like_max_count_and_cached_until_refs_move() {
    let sandbox = Sandbox::new("more_commits_than_the_cap_are_truncated_like_max_count_and_cached_until_refs_move");
    let (_, local) = setup(&sandbox, 2);
    for index in 0..25 {
        sandbox.write(&local, "a.txt", &format!("{index}\n"));
        sandbox.commit(&local, &format!("local {index}"));
    }
    let git = common::native([]);
    let result = read(&git, &local, 10);
    assert!(result.truncated);
    assert_eq!(result.ids, expected(&local, Some(10)));
    assert!(Arc::ptr_eq(&result, &read(&git, &local, 10))); // unchanged: no process
    assert_eq!(read(&git, &local, 25).ids.len(), 25);
    assert!(!read(&git, &local, 25).truncated);

    sandbox.write(&local, "a.txt", "one more\n");
    sandbox.commit(&local, "one more");
    let after = read(&git, &local, 25);
    assert!(after.truncated);
    assert_eq!(after.ids, expected(&local, Some(25)));
    run(&local, &["push", "--quiet"]);
    assert!(read(&git, &local, 25).ids.is_empty());
}

#[test]
fn the_missing_upstream_messages_are_recognised() {
    assert!(Git::is_missing_upstream("fatal: no upstream configured for branch 'main'\n"));
    assert!(Git::is_missing_upstream("fatal: HEAD does not point to a branch"));
    assert!(Git::is_missing_upstream("fatal: no such branch: 'x'"));
    assert!(Git::is_missing_upstream("fatal: upstream branch 'refs/heads/x' not stored as a remote-tracking branch"));
    assert!(Git::is_missing_upstream("fatal: bad revision '@{upstream}..HEAD'"));
    assert!(!Git::is_missing_upstream("fatal: not a git repository"));
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
