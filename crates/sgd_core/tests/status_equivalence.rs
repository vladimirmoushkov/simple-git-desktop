//! The in-process status must equal `git status --porcelain=v2` whenever it answers. Port of
//! `StatusEquivalenceTests.cs`.
//!
//! C# calls the native route directly (`TryReadWorkspaceStatus`); here the public read runs with the route forced
//! to `Native` and `last_route("status")` says whether the in-process read answered or declined to Git.

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, ReadOptions, ReadRoute, RepositoryStatus};
use std::path::Path;

fn describe(status: &RepositoryStatus) -> String {
    let mut text = format!(
        "{:?}|{:?}|{:?}|{}|{}|{:?}",
        status.head, status.branch, status.upstream, status.ahead, status.behind, status.operation
    );
    for change in &status.changes {
        text.push_str(&format!("\n{change:?}"));
    }
    text
}

fn native_git() -> Git {
    let git = common::git();
    git.set_read_options(ReadOptions { status: ReadRoute::Native, ..ReadOptions::default() });
    git
}

/// Reads the status both ways and compares; returns whether the in-process route answered.
fn assert_equivalent(git: &Git, checkout: &Path) -> bool {
    let location = git.open(checkout).expect("open");
    let read = git.status(&location).expect("status");
    let native = git.last_route("status") == Some("native");
    let command = git.status_command(&location).expect("git status");
    assert_eq!(describe(&command), describe(&read), "the public read must agree with Git whichever route it takes");
    native
}

fn ordinary_changes_match_git(autocrlf: bool) {
    let sandbox = Sandbox::new(&format!("ordinary_changes_match_git_{autocrlf}"));
    let repo = sandbox.init_with("repo", autocrlf);
    sandbox.write(&repo, "a.txt", "one\ntwo\n");
    sandbox.write(&repo, "crlf.txt", "one\r\ntwo\r\n");
    sandbox.write(&repo, "dir/nested/b.txt", "b\n");
    sandbox.write(&repo, "with space/c d.txt", "c\n");
    sandbox.write(&repo, "unicode/Ünïcødé ファイル.txt", "u\n");
    sandbox.write(&repo, "deleted.txt", "gone soon\n");
    sandbox.write(&repo, ".gitignore", "*.log\nbuild/\n");
    sandbox.commit(&repo, "base");

    sandbox.write(&repo, "a.txt", "one\ntwo\nthree\n");
    sandbox.write(&repo, "crlf.txt", "one\r\nTWO\r\n");
    std::fs::remove_file(repo.join("deleted.txt")).unwrap();
    sandbox.write(&repo, "dir/nested/b.txt", "b staged\n");
    run(&repo, &["add", "dir/nested/b.txt"]);
    sandbox.write(&repo, "dir/nested/b.txt", "b staged and modified\n");
    sandbox.write(&repo, "new/deep/untracked file.txt", "u\n");
    sandbox.write(&repo, "ignored.log", "ignored\n");
    sandbox.write(&repo, "build/out.bin", "ignored dir\n");
    sandbox.write(&repo, "staged-new.txt", "added\n");
    run(&repo, &["add", "staged-new.txt"]);
    sandbox.write(&repo, "unicode/Ünïcødé ファイル.txt", "u2\n");

    let git = native_git();
    assert!(assert_equivalent(&git, &repo), "the fast path really ran");
}

#[test]
fn ordinary_changes_match_git_without_autocrlf() {
    ordinary_changes_match_git(false);
}

#[test]
fn ordinary_changes_match_git_with_autocrlf() {
    ordinary_changes_match_git(true);
}

#[test]
fn upstream_tracking_and_detached_head_match_git() {
    let sandbox = Sandbox::new("upstream_tracking_and_detached_head_match_git");
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "1\n");
    sandbox.commit(&repo, "one");
    run(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
    run(&repo, &["push", "--quiet", "-u", "origin", "main"]);
    sandbox.write(&repo, "a.txt", "2\n");
    sandbox.commit(&repo, "two");
    sandbox.write(&repo, "a.txt", "3\n");
    sandbox.commit(&repo, "three");

    let git = native_git();
    assert!(assert_equivalent(&git, &repo)); // ahead 2

    run(&repo, &["reset", "--quiet", "--hard", "HEAD~2"]);
    run(&repo, &["fetch", "--quiet", "origin"]);
    assert_equivalent(&git, &repo); // behind 0, ahead 0

    run(&repo, &["checkout", "--quiet", "--detach", "HEAD"]);
    assert_equivalent(&git, &repo);
}

#[test]
fn declines_rather_than_differs_for_renames_attributes_and_new_index_formats() {
    let sandbox = Sandbox::new("declines_rather_than_differs");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "old name.txt", "same content for rename detection\nline two\nline three\n");
    sandbox.write(&repo, "sub/.gitattributes", "*.txt text eol=crlf\n");
    sandbox.write(&repo, "sub/x.txt", "x\n");
    sandbox.commit(&repo, "base");
    let git = native_git();

    run(&repo, &["mv", "old name.txt", "new name.txt"]);
    assert_equivalent(&git, &repo); // staged rename: native declines, Git pairs it
    run(&repo, &["mv", "new name.txt", "old name.txt"]);

    sandbox.write(&repo, "sub/.gitattributes", "*.txt filter=custom\n");
    assert_equivalent(&git, &repo);

    sandbox.write(&repo, "intent.txt", "intent\n");
    run(&repo, &["add", "--intent-to-add", "intent.txt"]); // index version 3
    assert!(!assert_equivalent(&git, &repo));
}

/// C# asserts that the in-process route declines here (libgit2 0.32 did not load a linked worktree's repository
/// configuration). The Rust pool checks that the configuration is loaded and may answer; what must hold either way
/// is that the answer equals Git's, autocrlf and the upstream included.
#[test]
fn linked_worktrees_match_git() {
    let sandbox = Sandbox::new("linked_worktrees_match_git");
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let repo = sandbox.init_with("repo", true);
    sandbox.write(&repo, "a.txt", "1\r\n");
    sandbox.commit(&repo, "one");
    run(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
    run(&repo, &["push", "--quiet", "origin", "main:feature"]);
    let linked = sandbox.path(&["linked"]);
    run(&repo, &["worktree", "add", "--quiet", "--track", "-b", "feature", linked.to_str().unwrap(), "origin/feature"]);
    sandbox.write(&linked, "a.txt", "2\r\n");
    sandbox.commit(&linked, "ahead");
    sandbox.write(&linked, "b.txt", "untracked\r\n");

    let git = native_git();
    assert_equivalent(&git, &linked);
    let status = git.status(&git.open(&linked).unwrap()).unwrap();
    assert_eq!((status.upstream.as_deref(), status.ahead), (Some("origin/feature"), 1));
}

#[test]
fn route_choice_follows_the_index_header() {
    let sandbox = Sandbox::new("route_choice_follows_the_index_header");
    let repo = sandbox.init("repo");
    for index in 0..50 {
        sandbox.write(&repo, &format!("f{index}.txt"), &format!("{index}\n"));
    }
    sandbox.commit(&repo, "files");
    let git = common::git();
    git.set_read_options(ReadOptions { native_status_entry_limit: 10, ..ReadOptions::default() });
    let location = git.open(&repo).unwrap();
    let opened = git.native_handles_opened();
    git.status(&location).unwrap();
    assert_eq!(git.native_handles_opened(), opened, "above the limit: no native work at all");
    assert_eq!(git.last_route("status"), Some("command"));

    // Under the limit the same read goes in-process.
    git.set_read_options(ReadOptions::default());
    git.status(&location).unwrap();
    assert_eq!(git.last_route("status"), Some("native"));
}
