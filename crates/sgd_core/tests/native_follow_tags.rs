//! `push.followTags`: the built-in engine's push sends the tags `git push` sends, and no others. Each case is made twice,
//! pushed once by Git and once by the engine, and the two remotes' references are compared.

mod common;

use common::{Sandbox, run};
use sgd_core::Git;
use std::path::{Path, PathBuf};

struct Side {
    told: PathBuf,
    work: PathBuf,
    remote: PathBuf,
}

fn annotated(work: &Path, name: &str, target: &str) {
    run(work, &["tag", "-a", "-m", name, name, target]);
}

/// A work tree with a remote, `push.followTags` set, and tags of every kind Git tells apart.
fn side(sandbox: &Sandbox, name: &str) -> Side {
    let remote = sandbox.path(&[name, "remote.git"]);
    std::fs::create_dir_all(&remote).unwrap();
    run(&remote, &["init", "--quiet", "--bare", "--initial-branch=main"]);
    let work = sandbox.init(&format!("{name}-work"));
    run(&work, &["remote", "add", "origin", remote.to_str().unwrap()]);
    sandbox.write(&work, "a.txt", "a\n");
    sandbox.commit(&work, "base");
    annotated(&work, "on-base", "HEAD");
    run(&work, &["push", "--quiet", "--set-upstream", "origin", "main"]);
    // a commit the remote has on another branch, and one it does not have
    run(&work, &["switch", "--quiet", "-c", "other"]);
    sandbox.write(&work, "o.txt", "o\n");
    sandbox.commit(&work, "other");
    run(&work, &["push", "--quiet", "origin", "other"]);
    annotated(&work, "on-other-branch", "HEAD");
    run(&work, &["switch", "--quiet", "-c", "side", "main"]);
    sandbox.write(&work, "s.txt", "s\n");
    sandbox.commit(&work, "side");
    annotated(&work, "on-side", "HEAD");
    run(&work, &["switch", "--quiet", "main"]);
    sandbox.write(&work, "b.txt", "b\n");
    sandbox.commit(&work, "one");
    run(&work, &["tag", "light"]);
    annotated(&work, "annotated", "HEAD");
    annotated(&work, "nested", "annotated");
    annotated(&work, "of-tree", "HEAD^{tree}");
    // what the pre-push hook is told, kept beside the two repositories
    let told = sandbox.path(&[name, "hook-input"]).to_string_lossy().replace('\\', "/");
    common::write_hook(work.join(".git/hooks/pre-push"), format!("#!/bin/sh\ncat >> '{told}'\n")).unwrap();
    run(&work, &["config", "push.followTags", "true"]);
    Side { told: sandbox.path(&[name, "hook-input"]), work, remote }
}

/// The names the other side holds. (The two sides' commits are equal: the dates of a sandbox are fixed.)
fn names(remote: &Path) -> String {
    run(remote, &["for-each-ref", "--format=%(refname) %(objecttype)"])
}

/// Pushes `main` on both sides and compares what arrived, and whether it failed.
fn push_both(git: &Git, command: &Side, native: &Side, label: &str) -> String {
    let expected =
        common::command().current_dir(&command.work).args(["push", "origin", "main:main"]).status().unwrap().success();
    let location = git.open(&native.work).unwrap();
    let actual = git.push(&location, "main", None, None);
    assert_eq!(actual.is_ok(), expected, "{label}: {actual:?}");
    assert_eq!(names(&native.remote), names(&command.remote), "{label}");
    // the same references in the same order (the ids differ where a tag object's date does)
    let lines = |side: &Side| -> Vec<String> {
        let text = std::fs::read_to_string(&side.told).unwrap_or_default();
        text.lines().map(|line| line.split(' ').step_by(2).collect::<Vec<_>>().join(" ")).collect()
    };
    assert_eq!(lines(native), lines(command), "{label}: what the hook is told");
    // and the remote-tracking branch is where Git leaves it
    let tracking = |side: &Side| {
        let at = |name: &str| run(&side.work, &["rev-parse", name]);
        (at("refs/remotes/origin/main") == at("main"), at("refs/remotes/origin/main") == at("main~1"))
    };
    assert_eq!(tracking(native), tracking(command), "{label}: the remote-tracking branch");
    names(&native.remote)
}

#[test]
fn a_push_with_follow_tags_sends_the_tags_git_sends() {
    common::git_executable();
    let sandbox = Sandbox::new("follow_tags");
    let (command, native) = (side(&sandbox, "command"), side(&sandbox, "native"));
    let git = common::native(Vec::new());

    let sent = push_both(&git, &command, &native, "a branch that moves");
    for name in ["on-base", "on-other-branch", "annotated", "nested"] {
        assert!(sent.contains(&format!("refs/tags/{name} tag")), "{name}: {sent}");
    }
    for name in ["on-side", "light", "of-tree"] {
        assert!(!sent.contains(name), "{name}: {sent}");
    }

    for work in [&command.work, &native.work] {
        annotated(work, "late", "HEAD");
    }
    let sent = push_both(&git, &command, &native, "up to date, with a new tag");
    assert!(sent.contains("refs/tags/late tag"), "{sent}");

    // the branch is rejected: Git sends the tags all the same
    for side in [&command, &native] {
        run(&side.remote, &["update-ref", "refs/heads/main", "refs/heads/other"]);
        sandbox.write(&side.work, "c.txt", "c\n");
        sandbox.commit(&side.work, "two");
        annotated(&side.work, "on-rejected", "HEAD");
    }
    let sent = push_both(&git, &command, &native, "a rejected branch");
    assert!(sent.contains("refs/tags/on-rejected tag"), "{sent}");

    // what went is said with the rejection, three names at most
    for name in ["r1", "r2", "r3", "r4"] {
        annotated(&native.work, name, "HEAD");
    }
    let location = git.open(&native.work).unwrap();
    let error = format!("{:#}", git.push(&location, "main", None, None).unwrap_err());
    assert!(error.contains("non-fast-forward"), "{error}");
    assert!(error.ends_with("4 tags were pushed: r1, r2, r3 and 1 more."), "{error}");
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
