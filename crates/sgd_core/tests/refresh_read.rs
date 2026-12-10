//! Reads a refresh makes without a Git process: the stash list from the stash reflog (equal to `git stash list` on both
//! routes) and the configured author, kept while the configuration files and HEAD are unchanged. Port of
//! `RefreshReadTests.cs`.

mod common;

use common::{Sandbox, run};
use sgd_core::{ReadOptions, ReadRoute, StashEntry};
use std::path::Path;

/// The list on the default route (which must be the in-process one) and on the command route.
fn both_routes(repo: &Path) -> (Vec<StashEntry>, Vec<StashEntry>) {
    let native = common::git();
    let command = common::git();
    command.set_read_options(ReadOptions { stash: ReadRoute::Command, ..ReadOptions::default() });
    let location = native.open(repo).unwrap();
    let from_native = native.stashes(&location).unwrap();
    assert_eq!(native.last_route("stash"), Some("native"), "the in-process route really answers");
    let from_command = command.stashes(&location).unwrap();
    assert_eq!(command.last_route("stash"), Some("command"));
    (from_native, from_command)
}

#[test]
fn the_stash_list_read_in_process_equals_gits() {
    let sandbox = Sandbox::new("the_stash_list_read_in_process_equals_gits");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "Base commit");
    sandbox.write(&repo, "a.txt", "a\nb\n");
    run(&repo, &["stash", "push", "--quiet", "-m", "Fix the login form"]);
    sandbox.write(&repo, "a.txt", "a\nc\n");
    sandbox.write(&repo, "new file.txt", "untracked\n");
    run(&repo, &["stash", "push", "--quiet", "--include-untracked"]);
    run(&repo, &["switch", "--quiet", "--detach"]);
    sandbox.write(&repo, "a.txt", "a\nd\n");
    run(&repo, &["stash", "push", "--quiet", "-m", "Ünïcødé: ファイル and a colon"]);
    run(&repo, &["switch", "--quiet", "-c", "feature/x"]);
    sandbox.write(&repo, "a.txt", "a\ne\n");
    run(&repo, &["add", "a.txt"]);
    run(&repo, &["stash", "push", "--quiet", "--staged", "-m", "Only staged"]);
    // Drop one in the middle: Git rewrites the reflog, refs/stash stays.
    run(&repo, &["stash", "drop", "--quiet", "stash@{2}"]);

    let (native, command) = both_routes(&repo);
    assert_eq!(command, native);
    assert_eq!(native.len(), 3);
}

#[test]
fn packed_references_and_an_empty_list_match_git() {
    let sandbox = Sandbox::new("packed_references_and_an_empty_list_match_git");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "Base commit");
    sandbox.write(&repo, "a.txt", "b\n");
    run(&repo, &["stash", "push", "--quiet", "-m", "Packed"]);
    run(&repo, &["pack-refs", "--all"]);
    let (native, command) = both_routes(&repo);
    assert_eq!(command, native);
    assert!(native.iter().any(|entry| entry.message.contains("Packed")));

    run(&repo, &["stash", "clear"]);
    let git = common::git();
    assert!(git.stashes(&git.open(&repo).unwrap()).unwrap().is_empty());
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

#[test]
fn the_configured_author_is_read_once_while_the_configuration_is_unchanged() {
    let sandbox = Sandbox::new("the_configured_author_is_read_once");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "a");
    run(&repo, &["config", "user.name", "Robin Example"]);
    let git = common::git();
    let location = git.open(&repo).unwrap();

    assert_eq!(git.configured_author(Some(&location)).unwrap().identity.name, "Robin Example");
    let started = git.processes_started();
    assert_eq!(git.configured_author(Some(&location)).unwrap().identity.name, "Robin Example");
    assert_eq!(git.processes_started(), started);

    run(&repo, &["config", "user.name", "Sam Example"]);
    assert_eq!(git.configured_author(Some(&location)).unwrap().identity.name, "Sam Example");
}

#[test]
fn an_onbranch_include_is_read_again_after_a_branch_switch() {
    let sandbox = Sandbox::new("an_onbranch_include_is_read_again");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "a");
    let included = sandbox.write(&sandbox.root, "work.gitconfig", "[user]\n\tname = Work Example\n");
    let included = included.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    run(&repo, &["config", "includeIf.onbranch:work.path", &included]);
    let git = common::git();
    let location = git.open(&repo).unwrap();
    assert_eq!(git.configured_author(Some(&location)).unwrap().identity.name, "Core Tests");
    run(&repo, &["switch", "--quiet", "-c", "work"]);
    assert_eq!(git.configured_author(Some(&location)).unwrap().identity.name, "Work Example");
}
