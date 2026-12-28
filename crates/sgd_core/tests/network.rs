//! Fetch, pull, push, clone and the remote lists against local bare remotes (no network, no credential store).

mod common;

use common::Sandbox;
use sgd_core::{Cancel, GitAuthentication, GitAuthenticationKind, is_cancelled};
use std::path::{Path, PathBuf};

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

fn other_clone_pushes(sandbox: &Sandbox, remote: &Path, name: &str) -> String {
    let other = sandbox.path(&["other"]);
    if !other.exists() {
        common::run(&sandbox.root, &["clone", "--quiet", remote.to_str().unwrap(), other.to_str().unwrap()]);
    }
    sandbox.write(&other, name, "x\n");
    let tip = sandbox.commit(&other, name);
    common::run(&other, &["push", "--quiet", "origin", "main"]);
    tip
}

#[test]
fn fetch_brings_the_remote_tips_and_a_pull_fast_forwards() {
    let sandbox = Sandbox::new("fetch_brings_the_remote_tips_and_a_pull_fast_forwards");
    let (remote, local) = setup(&sandbox);
    let git = common::native([]);
    let location = git.open(&local).unwrap();

    let tip = other_clone_pushes(&sandbox, &remote, "b.txt");
    git.fetch(&location, &Cancel::new(), None).unwrap();
    assert_eq!(common::run(&local, &["rev-parse", "origin/main"]).trim(), tip);
    assert_ne!(common::run(&local, &["rev-parse", "HEAD"]).trim(), tip);

    let tip = other_clone_pushes(&sandbox, &remote, "c.txt");
    git.pull(&location, None).unwrap();
    assert_eq!(common::run(&local, &["rev-parse", "HEAD"]).trim(), tip);
    assert!(local.join("c.txt").exists());
}

#[test]
fn a_pull_that_is_not_a_fast_forward_is_refused_and_changes_nothing() {
    let sandbox = Sandbox::new("a_pull_that_is_not_a_fast_forward_is_refused_and_changes_nothing");
    let (remote, local) = setup(&sandbox);
    let git = common::native([]);
    let location = git.open(&local).unwrap();
    other_clone_pushes(&sandbox, &remote, "b.txt");
    sandbox.write(&local, "local.txt", "l\n");
    let head = sandbox.commit(&local, "local");

    assert!(git.pull(&location, None).is_err());
    assert_eq!(common::run(&local, &["rev-parse", "HEAD"]).trim(), head);
    assert_eq!(common::run(&local, &["status", "--porcelain"]), "");
}

#[test]
fn push_publishes_the_branch_and_the_first_push_sets_the_upstream() {
    let sandbox = Sandbox::new("push_publishes_the_branch_and_the_first_push_sets_the_upstream");
    let (remote, local) = setup(&sandbox);
    let git = common::native([]);
    let location = git.open(&local).unwrap();

    sandbox.write(&local, "b.txt", "b\n");
    let tip = sandbox.commit(&local, "two");
    git.push(&location, "main", None, None).unwrap();
    assert_eq!(common::run(&remote, &["rev-parse", "main"]).trim(), tip);

    common::run(&local, &["switch", "--quiet", "-c", "feature/new"]);
    sandbox.write(&local, "c.txt", "c\n");
    let feature = sandbox.commit(&local, "three");
    git.push(&location, "feature/new", Some("origin"), None).unwrap();
    assert_eq!(common::run(&remote, &["rev-parse", "feature/new"]).trim(), feature);
    assert_eq!(
        common::run(&local, &["rev-parse", "--abbrev-ref", "feature/new@{upstream}"]).trim(),
        "origin/feature/new"
    );
}

#[test]
fn clone_creates_the_checkout_and_refuses_an_existing_one() {
    let sandbox = Sandbox::new("clone_creates_the_checkout_and_refuses_an_existing_one");
    let (remote, _) = setup(&sandbox);
    let git = common::native([]);
    let target = sandbox.path(&["clone"]);

    let location = git.clone_repository(remote.to_str().unwrap(), &target, &Cancel::new(), None).unwrap();
    assert_eq!(location.worktree_path.as_deref().map(|p| p.join("a.txt").exists()), Some(true));
    let error = git.clone_repository(remote.to_str().unwrap(), &target, &Cancel::new(), None).unwrap_err();
    assert!(!is_cancelled(&error));
}

#[test]
fn remotes_are_listed_and_the_remote_page_is_derived_from_the_url() {
    let sandbox = Sandbox::new("remotes_are_listed_and_the_remote_page_is_derived_from_the_url");
    let (_, local) = setup(&sandbox);
    let git = common::native([]);
    let location = git.open(&local).unwrap();
    common::run(&local, &["remote", "add", "github", "git@github.com:example/project.git"]);
    common::run(&local, &["remote", "add", "web", "https://user:secret@example.com/team/repo.git"]);

    assert_eq!(git.list_remotes(&location).unwrap(), ["github", "origin", "web"]);
    assert_eq!(git.get_remote_page_for(&location, "origin").unwrap(), None, "a local path has no page");
    assert_eq!(git.get_remote_page_for(&location, "web").unwrap().as_deref(), Some("https://example.com/team/repo"));
    assert_eq!(
        git.get_remote_page_for(&location, "github").unwrap().as_deref(),
        Some("https://github.com/example/project")
    );
    assert_eq!(git.get_remote_page(&location, Some("main")).unwrap(), None, "origin is a path");
}

/// Simulated: validation only, no key, agent or credential store is involved.
#[test]
fn an_authentication_profile_that_cannot_work_is_refused_before_a_transfer() {
    let sandbox = Sandbox::new("an_authentication_profile_that_cannot_work_is_refused_before_a_transfer");
    let (_, local) = setup(&sandbox);
    let git = common::native([]);
    let location = git.open(&local).unwrap();
    let missing_key = GitAuthentication {
        kind: GitAuthenticationKind::OpenSshKey,
        client_path: None,
        key_path: Some(sandbox.path(&["no-such-key"]).to_string_lossy().into_owned()),
    };
    let profiles = std::collections::HashMap::from([("origin".to_string(), missing_key)]);
    let error = git.fetch(&location, &Cancel::new(), Some(&profiles)).unwrap_err();
    // Refused by validation (an SSH profile for a folder as the address), before any transfer starts.
    assert_eq!(error.to_string(), "Choose an SSH URL for this authentication method.");
    assert!(!is_cancelled(&error));
}

#[test]
fn check_remote_reaches_a_remote_and_reports_one_that_is_missing() {
    let sandbox = Sandbox::new("check_remote_reaches_a_remote_and_reports_one_that_is_missing");
    let (_remote, local) = setup(&sandbox);
    let git = common::native([]);
    let location = git.open(&local).unwrap();
    git.check_remote(&location, "origin", &Cancel::new(), None).unwrap();

    let error = git.check_remote(&location, "nowhere", &Cancel::new(), None).unwrap_err();
    assert!(!error.to_string().is_empty());

    // A remote whose folder is gone fails with Git's message, not silently.
    common::run(&local, &["remote", "add", "gone", sandbox.path(&["not-there.git"]).to_str().unwrap()]);
    assert!(git.check_remote(&location, "gone", &Cancel::new(), None).is_err());
}

#[test]
fn check_remote_stops_when_cancelled_first() {
    let sandbox = Sandbox::new("check_remote_stops_when_cancelled_first");
    let (_remote, local) = setup(&sandbox);
    let git = common::native([]);
    let location = git.open(&local).unwrap();
    let cancel = Cancel::new();
    cancel.cancel();
    let error = git.check_remote(&location, "origin", &cancel, None).unwrap_err();
    assert!(is_cancelled(&error));
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
