//! The commits card's reads must equal Git: `read_sync_tips` equals `git rev-parse --verify HEAD^{commit}` and
//! `@{upstream}^{commit}` on both routes, and the ranges equal `git log HEAD..@{upstream}`, `git log @{upstream}..HEAD`
//! and `git log HEAD --not --remotes`. Port of `SyncCommitsTests.cs` (the Git 2.39 `is_missing_upstream` cases are a
//! unit test in `src/sync_commits.rs`).

mod common;

use common::Sandbox;
use sgd_core::{Git, GitCommitRange, GitSyncTips, ReadOptions, ReadRoute};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

fn core(native: bool) -> Git {
    let git = common::git();
    git.set_read_options(ReadOptions {
        sync_tips: if native { ReadRoute::Auto } else { ReadRoute::Command },
        ..Default::default()
    });
    git
}

/// (ID, author, subject) of `git log` over `range`, newest first.
fn expected(repo: &Path, range: &[&str]) -> Vec<(String, String, String)> {
    let mut args = vec!["log", "-z", "--format=%H%x00%an%x00%s"];
    args.extend_from_slice(range);
    args.push("--");
    let output = common::run(repo, &args);
    let fields: Vec<&str> = output.split('\0').collect();
    fields
        .chunks(3)
        .filter(|chunk| chunk.len() == 3)
        .map(|f| (f[0].trim_matches('\n').to_string(), f[1].to_string(), f[2].to_string()))
        .collect()
}

fn rows(range: &GitCommitRange) -> Vec<(String, String, String)> {
    range.commits.iter().map(|c| (c.id.clone(), c.author.clone(), c.subject.clone())).collect()
}

/// `git rev-parse --verify --quiet name`, None when Git does not resolve it.
fn rev_parse(repo: &Path, name: &str) -> Option<String> {
    let output = Command::new(common::git_executable())
        .current_dir(repo)
        .args(["rev-parse", "--verify", "--quiet", name])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .expect("start git");
    output.status.success().then(|| String::from_utf8(output.stdout).unwrap().trim().to_string())
}

/// A bare remote and a clone tracking origin/main with two published commits.
fn setup(sandbox: &Sandbox) -> (PathBuf, PathBuf) {
    let remote = sandbox.path(&["remote.git"]);
    common::run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let local = sandbox.init("local");
    sandbox.write(&local, "base.txt", "0\n");
    sandbox.commit(&local, "published 0");
    sandbox.write(&local, "base.txt", "1\n");
    sandbox.commit(&local, "published 1");
    common::run(&local, &["remote", "add", "origin", remote.to_str().unwrap()]);
    common::run(&local, &["push", "--quiet", "-u", "origin", "main"]);
    (remote, local)
}

/// Another clone pushes `count` commits by Mira Okafor; the local clone fetches them.
fn remote_gains(sandbox: &Sandbox, remote: &Path, local: &Path, count: usize) {
    let other = sandbox.path(&["other"]);
    common::run(&sandbox.root, &["clone", "--quiet", remote.to_str().unwrap(), other.to_str().unwrap()]);
    for index in 0..count {
        sandbox.write(&other, "remote.txt", &format!("{index}\n"));
        common::run(&other, &["add", "-A"]);
        common::run(
            &other,
            &[
                "-c",
                "user.name=Mira Okafor",
                "-c",
                "user.email=mira@example.com",
                "commit",
                "--quiet",
                "-m",
                &format!("Remote change {index}"),
            ],
        );
    }
    common::run(&other, &["push", "--quiet", "origin", "main"]);
    common::run(local, &["fetch", "--quiet"]);
}

fn local_commits(sandbox: &Sandbox, local: &Path, count: usize) {
    for index in 0..count {
        sandbox.write(local, "local.txt", &format!("{index}\n"));
        sandbox.commit(local, &format!("Local change {index}"));
    }
}

fn both_routes(test: impl Fn(bool)) {
    test(true);
    test(false);
}

#[test]
fn ahead_lists_what_a_push_sends() {
    both_routes(|native| {
        let sandbox = Sandbox::new("ahead_lists_what_a_push_sends");
        let (_, local) = setup(&sandbox);
        local_commits(&sandbox, &local, 2);
        let git = core(native);
        let location = git.open(&local).unwrap();

        let tips = git.read_sync_tips(&location).unwrap();
        assert_eq!(
            tips,
            GitSyncTips {
                head: rev_parse(&local, "HEAD^{commit}"),
                upstream: rev_parse(&local, "@{upstream}^{commit}")
            }
        );
        let outgoing = git.list_outgoing_commits(&location, 6).unwrap();
        assert_eq!(expected(&local, &["@{upstream}..HEAD"]), rows(&outgoing));
        assert_eq!(outgoing.count, 2);
        assert!(!outgoing.truncated());
        assert_eq!((outgoing.head.clone(), outgoing.upstream.clone()), (tips.head, tips.upstream));
        assert!(outgoing.commits.iter().all(|c| c.date.len() >= 20 && c.date.contains('T')), "ISO dates");
        let incoming = git.list_incoming_commits(&location, 6).unwrap();
        assert!(incoming.commits.is_empty());
        assert_eq!(incoming.count, 0);
    });
}

#[test]
fn behind_lists_what_a_pull_brings_with_the_authors() {
    both_routes(|native| {
        let sandbox = Sandbox::new("behind_lists_what_a_pull_brings_with_the_authors");
        let (remote, local) = setup(&sandbox);
        remote_gains(&sandbox, &remote, &local, 3);
        let git = core(native);
        let location = git.open(&local).unwrap();

        let incoming = git.list_incoming_commits(&location, 6).unwrap();
        assert_eq!(expected(&local, &["HEAD..@{upstream}"]), rows(&incoming));
        assert_eq!(incoming.count, 3);
        assert!(incoming.commits.iter().all(|c| c.author == "Mira Okafor"));
        assert_eq!(incoming.commits[0].subject, "Remote change 2");
        assert!(git.list_outgoing_commits(&location, 6).unwrap().commits.is_empty());
    });
}

#[test]
fn a_diverged_branch_lists_both_sides() {
    both_routes(|native| {
        let sandbox = Sandbox::new("a_diverged_branch_lists_both_sides");
        let (remote, local) = setup(&sandbox);
        remote_gains(&sandbox, &remote, &local, 3);
        local_commits(&sandbox, &local, 2);
        let git = core(native);
        let location = git.open(&local).unwrap();
        let status = git.status(&location).unwrap();
        assert_eq!((status.ahead, status.behind), (2, 3));

        let outgoing = git.list_outgoing_commits(&location, 6).unwrap();
        let incoming = git.list_incoming_commits(&location, 6).unwrap();
        assert_eq!(expected(&local, &["@{upstream}..HEAD"]), rows(&outgoing));
        assert_eq!(expected(&local, &["HEAD..@{upstream}"]), rows(&incoming));
        assert_eq!((status.ahead as usize, status.behind as usize), (outgoing.count, incoming.count));
    });
}

#[test]
fn more_commits_than_the_limit_keep_the_newest_and_count_them_all() {
    both_routes(|native| {
        let sandbox = Sandbox::new("more_commits_than_the_limit_keep_the_newest_and_count_them_all");
        let (remote, local) = setup(&sandbox);
        remote_gains(&sandbox, &remote, &local, 9);
        let git = core(native);
        let location = git.open(&local).unwrap();

        let incoming = git.list_incoming_commits(&location, 6).unwrap();
        assert_eq!(expected(&local, &["--max-count=6", "HEAD..@{upstream}"]), rows(&incoming));
        assert_eq!(incoming.count, 9);
        assert!(incoming.truncated());
        // Exactly the limit: not truncated, one process.
        let exact = git.list_incoming_commits(&location, 9).unwrap();
        assert_eq!(exact.commits.len(), 9);
        assert!(!exact.truncated());
    });
}

#[test]
fn no_upstream_detached_unborn_and_a_gone_upstream_have_no_range() {
    both_routes(|native| {
        let sandbox = Sandbox::new("no_upstream_detached_unborn_and_a_gone_upstream_have_no_range");
        let git = core(native);

        let unborn = sandbox.init("unborn");
        let location = git.open(&unborn).unwrap();
        assert_eq!(git.read_sync_tips(&location).unwrap(), GitSyncTips::default());
        assert!(git.list_incoming_commits(&location, 6).unwrap().commits.is_empty());
        assert_eq!(git.list_unpublished_commits(&location, 6).unwrap(), GitCommitRange::default());

        let (_, local) = setup(&sandbox);
        let location = git.open(&local).unwrap();
        common::run(&local, &["checkout", "--quiet", "-b", "topic"]);
        local_commits(&sandbox, &local, 1);
        let head_only = || GitSyncTips { head: rev_parse(&local, "HEAD^{commit}"), upstream: None };
        assert_eq!(git.read_sync_tips(&location).unwrap(), head_only());
        assert_eq!(git.list_outgoing_commits(&location, 6).unwrap().count, 0);

        common::run(&local, &["checkout", "--quiet", "--detach", "main"]);
        assert_eq!(git.read_sync_tips(&location).unwrap(), head_only());
        assert_eq!(git.list_incoming_commits(&location, 6).unwrap().count, 0);

        // The upstream's ref is gone (deleted on the remote and pruned): Git's @{upstream} does not resolve.
        common::run(&local, &["checkout", "--quiet", "main"]);
        common::run(&local, &["update-ref", "-d", "refs/remotes/origin/main"]);
        assert_eq!(git.read_sync_tips(&location).unwrap(), head_only());
        assert_eq!(git.list_incoming_commits(&location, 6).unwrap().count, 0);
    });
}

#[test]
fn unpublished_commits_are_those_on_no_remote() {
    both_routes(|native| {
        let sandbox = Sandbox::new("unpublished_commits_are_those_on_no_remote");
        let (_, local) = setup(&sandbox);
        common::run(&local, &["checkout", "--quiet", "-b", "feature/x"]);
        let git = core(native);
        let location = git.open(&local).unwrap();
        // A new branch at a published commit: nothing to publish but the branch itself.
        assert_eq!(git.list_unpublished_commits(&location, 6).unwrap().count, 0);

        local_commits(&sandbox, &local, 8);
        let unpublished = git.list_unpublished_commits(&location, 6).unwrap();
        assert_eq!(expected(&local, &["--max-count=6", "HEAD", "--not", "--remotes"]), rows(&unpublished));
        assert_eq!(unpublished.count, 8);
        assert_eq!(unpublished.upstream, None);
        assert_eq!(unpublished.head, rev_parse(&local, "HEAD^{commit}"));

        // Pushing some of them elsewhere (another remote-tracking branch) leaves the rest.
        common::run(&local, &["push", "--quiet", "origin", "HEAD~3:refs/heads/shared"]);
        let unpublished = git.list_unpublished_commits(&location, 6).unwrap();
        assert_eq!(expected(&local, &["HEAD", "--not", "--remotes"]), rows(&unpublished));
        assert_eq!(unpublished.count, 3);
    });
}

#[test]
fn an_unusable_limit_is_refused() {
    let sandbox = Sandbox::new("an_unusable_limit_is_refused");
    let (_, local) = setup(&sandbox);
    let git = common::git();
    let location = git.open(&local).unwrap();
    let error = git.list_incoming_commits(&location, 0).unwrap_err();
    assert!(error.downcast_ref::<sgd_core::InvalidArgument>().is_some(), "{error:?}");
}

#[test]
fn the_last_fetch_is_the_newest_fetch_head_of_the_repository_and_its_worktrees() {
    let sandbox = Sandbox::new("the_last_fetch_is_the_newest_fetch_head_of_the_repository_and_its_worktrees");
    let (_, local) = setup(&sandbox);
    let git = common::git();
    let main = git.open(&local).unwrap();
    assert_eq!(Git::read_last_fetch_time(&main), None);

    // A fetch in a linked worktree writes FETCH_HEAD in that worktree's Git directory.
    let linked = sandbox.path(&["linked"]);
    common::run(&local, &["worktree", "add", "--quiet", "-b", "linked", linked.to_str().unwrap()]);
    common::run(&linked, &["fetch", "--quiet", "origin"]);
    let linked_head = local.join(".git").join("worktrees").join("linked").join("FETCH_HEAD");
    let written = std::fs::metadata(&linked_head).unwrap().modified().unwrap();
    assert_eq!(Git::read_last_fetch_time(&main), Some(written));
    assert_eq!(Git::read_last_fetch_time(&git.open(&linked).unwrap()), Some(written));

    // A later fetch in the main checkout is newer.
    let older = written - Duration::from_secs(2 * 3600);
    std::fs::File::options().write(true).open(&linked_head).unwrap().set_modified(older).unwrap();
    common::run(&local, &["fetch", "--quiet", "origin"]);
    let main_head: SystemTime = std::fs::metadata(local.join(".git").join("FETCH_HEAD")).unwrap().modified().unwrap();
    assert_eq!(Git::read_last_fetch_time(&main), Some(main_head));
}
