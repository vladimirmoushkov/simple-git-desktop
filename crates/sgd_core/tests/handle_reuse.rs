//! A reused libgit2 handle must see every change the Git command line makes. Port of `HandleReuseTests` in
//! `IndexAndHandleTests.cs`.

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, ReadOptions, ReadRoute, RepositoryLocation, RepositoryStatus};
use std::path::Path;

fn describe(status: &RepositoryStatus) -> String {
    let mut text =
        format!("{:?}|{:?}|{:?}|{}|{}", status.head, status.branch, status.upstream, status.ahead, status.behind);
    for change in &status.changes {
        text.push_str(&format!("\n{change:?}"));
    }
    text
}

fn same(git: &Git, location: &RepositoryLocation, repo: &Path, step: &str) {
    let read = git.status(location).unwrap();
    assert_eq!(git.last_route("status"), Some("native"), "native status answered after: {step}");
    assert_eq!(describe(&common::oracle::workspace_status(repo).unwrap()), describe(&read), "after: {step}");
    let tip = run(repo, &["rev-parse", "HEAD"]).trim().to_string();
    let page = git.history_page(location, &tip, 0, 5).unwrap();
    assert_eq!(git.last_route("history"), Some("native"), "native history answered after: {step}");
    let log: Vec<String> = run(repo, &["log", "-5", "--format=%H"]).lines().map(String::from).collect();
    assert_eq!(log, page.items.iter().map(|commit| commit.id.clone()).collect::<Vec<_>>(), "after: {step}");
}

#[test]
fn changes_made_by_git_are_visible_to_a_reused_handle() {
    let sandbox = Sandbox::new("changes_made_by_git_are_visible_to_a_reused_handle");
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "1\n");
    sandbox.write(&repo, "b.txt", "b\n");
    sandbox.commit(&repo, "one");
    run(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
    run(&repo, &["push", "--quiet", "-u", "origin", "main"]);

    let git = common::native([]);
    git.set_read_options(ReadOptions {
        status: ReadRoute::Native,
        commit_files: ReadRoute::Native,
        ..ReadOptions::default()
    });
    let location = git.open(&repo).unwrap();

    same(&git, &location, &repo, "open");
    let opened = git.native_handles_opened();

    sandbox.write(&repo, "a.txt", "2\n");
    sandbox.commit(&repo, "new commit");
    same(&git, &location, &repo, "new commit");

    sandbox.write(&repo, "b.txt", "staged\n");
    run(&repo, &["add", "b.txt"]);
    same(&git, &location, &repo, "index change");

    run(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    same(&git, &location, &repo, "ref update");
    run(&repo, &["branch", "feature"]);
    run(&repo, &["pack-refs", "--all"]);
    run(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD~1"]);
    same(&git, &location, &repo, "packed refs");
    assert_eq!(git.native_handles_opened(), opened, "the same handle served every read so far");

    run(&repo, &["config", "status.showUntrackedFiles", "all"]);
    run(&repo, &["config", "core.autocrlf", "true"]);
    sandbox.write(&repo, "c.txt", "crlf\r\n");
    same(&git, &location, &repo, "config change");
    assert!(git.native_handles_opened() > opened, "a configuration change reopens the handle");

    run(&repo, &["gc", "--quiet", "--prune=now"]);
    sandbox.write(&repo, "d.txt", "after repack\n");
    sandbox.commit(&repo, "after gc");
    same(&git, &location, &repo, "repack");
}
