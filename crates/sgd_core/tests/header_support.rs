//! Core support for the header actions: `Git::rewrite_remote` (force-with-lease of a rewritten branch) and
//! `Git::read_branch_details` (upstreams, ahead/behind and remote-tracking branches). Local bare remotes only.

mod common;

use common::Sandbox;
use sgd_core::Cancel;
use std::path::PathBuf;

fn setup(sandbox: &Sandbox) -> (PathBuf, PathBuf) {
    let remote = sandbox.path(&["remote.git"]);
    common::run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let local = sandbox.init("local");
    sandbox.write(&local, "a.txt", "a\n");
    sandbox.commit(&local, "one");
    common::run(&local, &["remote", "add", "origin", remote.to_str().unwrap()]);
    common::run(&local, &["push", "--quiet", "-u", "origin", "main"]);
    (remote, local)
}

#[test]
fn rewrite_remote_replaces_the_remote_branch_with_the_local_one() {
    let sandbox = Sandbox::new("rewrite_remote_replaces_the_remote_branch_with_the_local_one");
    let (remote, local) = setup(&sandbox);
    let git = common::native([]);
    let location = git.open(&local).unwrap();

    // The local branch is rewritten: its last commit is amended.
    sandbox.write(&local, "b.txt", "b\n");
    sandbox.commit(&local, "two");
    common::run(&local, &["push", "--quiet", "origin", "main"]);
    common::run(&local, &["commit", "--quiet", "--amend", "-m", "two, reworded"]);
    common::run(&local, &["fetch", "--quiet", "origin"]);
    let head = common::run(&local, &["rev-parse", "HEAD"]).trim().to_string();

    let rewrite = git.prepare_remote_rewrite(&location, "main", &head, &Cancel::new()).unwrap();
    let seen = std::sync::Mutex::new(0usize);
    git.rewrite_remote(&location, &rewrite, Some(&|_| *seen.lock().unwrap() += 1), &Cancel::new(), None).unwrap();
    assert_eq!(common::run(&remote, &["rev-parse", "refs/heads/main"]).trim(), head);
}

#[test]
fn rewrite_remote_is_refused_when_the_remote_moved_after_the_last_fetch() {
    let sandbox = Sandbox::new("rewrite_remote_is_refused_when_the_remote_moved_after_the_last_fetch");
    let (remote, local) = setup(&sandbox);
    let git = common::native([]);
    let location = git.open(&local).unwrap();
    sandbox.write(&local, "b.txt", "b\n");
    sandbox.commit(&local, "two");
    common::run(&local, &["push", "--quiet", "origin", "main"]);
    common::run(&local, &["commit", "--quiet", "--amend", "-m", "two, reworded"]);
    common::run(&local, &["fetch", "--quiet", "origin"]);
    let head = common::run(&local, &["rev-parse", "HEAD"]).trim().to_string();
    let rewrite = git.prepare_remote_rewrite(&location, "main", &head, &Cancel::new()).unwrap();

    // Somebody else pushes after the fetch.
    let other = sandbox.path(&["other"]);
    common::run(&sandbox.root, &["clone", "--quiet", remote.to_str().unwrap(), other.to_str().unwrap()]);
    sandbox.write(&other, "c.txt", "c\n");
    sandbox.commit(&other, "three");
    common::run(&other, &["push", "--quiet", "--force", "origin", "main"]);
    let moved = common::run(&remote, &["rev-parse", "refs/heads/main"]).trim().to_string();

    let error = git.rewrite_remote(&location, &rewrite, None, &Cancel::new(), None).unwrap_err();
    assert!(error.to_string().contains("stale info"), "{error}");
    assert_eq!(common::run(&remote, &["rev-parse", "refs/heads/main"]).trim(), moved);
}

#[test]
fn branch_details_report_upstreams_counts_gone_upstreams_and_remote_branches() {
    let sandbox = Sandbox::new("branch_details_report_upstreams_counts_gone_upstreams_and_remote_branches");
    let (_remote, local) = setup(&sandbox);
    let git = common::native([]);
    let location = git.open(&local).unwrap();
    common::run(&local, &["branch", "--quiet", "topic"]);
    common::run(&local, &["push", "--quiet", "-u", "origin", "topic"]);
    common::run(&local, &["branch", "--quiet", "lonely"]);
    sandbox.write(&local, "b.txt", "b\n");
    sandbox.commit(&local, "two");
    // The remote branch is deleted and pruned: topic's upstream is gone.
    common::run(&local, &["push", "--quiet", "origin", "--delete", "topic"]);
    common::run(&local, &["fetch", "--quiet", "--prune", "origin"]);
    common::run(&local, &["push", "--quiet", "origin", "main:extra"]);
    common::run(&local, &["fetch", "--quiet", "origin"]);

    let details = git.read_branch_details(&location, &Cancel::new()).unwrap();
    let main = &details.tracking["main"];
    assert_eq!((main.upstream.as_str(), main.ahead, main.behind), ("origin/main", Some(1), Some(0)));
    assert!(!details.tracking.contains_key("lonely"));
    let topic = &details.tracking["topic"];
    assert!(topic.is_gone());
    assert_eq!(topic.upstream, "origin/topic");
    assert_eq!(details.remote_branches, vec!["origin/extra".to_string(), "origin/main".to_string()]);
}
