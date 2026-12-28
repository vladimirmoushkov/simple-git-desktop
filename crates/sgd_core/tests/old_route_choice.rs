//! Goes with the command route: these tests need the old mixed mode, a command Git whose reads go in-process. That mode
//! declines in a process where the built-in engine has run, so they stand in a program of their own.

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

/// Reads the status both ways and compares; returns whether the in-process route answered.
fn assert_equivalent(git: &Git, checkout: &Path) -> bool {
    let location = git.open(checkout).expect("open");
    let read = git.status(&location).expect("status");
    let native = git.last_route("status") == Some("native");
    let command = common::oracle::workspace_status(checkout).expect("git status");
    assert_eq!(describe(&command), describe(&read), "the public read must agree with Git whichever route it takes");
    native
}

#[test]
fn declines_rather_than_differs_for_renames_attributes_and_new_index_formats() {
    let sandbox = Sandbox::new("declines_rather_than_differs");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "old name.txt", "same content for rename detection\nline two\nline three\n");
    sandbox.write(&repo, "sub/.gitattributes", "*.txt text eol=crlf\n");
    sandbox.write(&repo, "sub/x.txt", "x\n");
    sandbox.commit(&repo, "base");
    let git = common::git();
    git.set_read_options(ReadOptions { status: ReadRoute::Native, ..ReadOptions::default() });

    run(&repo, &["mv", "old name.txt", "new name.txt"]);
    assert_equivalent(&git, &repo); // staged rename: native declines, Git pairs it
    run(&repo, &["mv", "new name.txt", "old name.txt"]);

    sandbox.write(&repo, "sub/.gitattributes", "*.txt filter=custom\n");
    assert_equivalent(&git, &repo);

    sandbox.write(&repo, "intent.txt", "intent\n");
    run(&repo, &["add", "--intent-to-add", "intent.txt"]); // index version 3
    assert!(!assert_equivalent(&git, &repo));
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

#[test]
fn replace_references_leave_the_stash_list_to_git() {
    let sandbox = Sandbox::new("replace_references_leave_the_stash_list_to_git");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    let first = sandbox.commit(&repo, "First");
    sandbox.write(&repo, "a.txt", "b\n");
    let second = sandbox.commit(&repo, "Second");
    run(&repo, &["replace", &second, &first]);
    sandbox.write(&repo, "a.txt", "c\n");
    run(&repo, &["stash", "push", "--quiet"]);
    let git = common::git();
    let location = git.open(&repo).unwrap();
    assert_eq!(git.stashes(&location).unwrap().len(), 1);
    assert_eq!(git.last_route("stash"), Some("command"));
}
