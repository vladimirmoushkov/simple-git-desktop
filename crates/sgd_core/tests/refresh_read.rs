//! Reads a refresh makes without a Git process: the stash list from the stash reflog (equal to what
//! `git log --walk-reflogs` lists) and the configured author, kept while the configuration files and HEAD are
//! unchanged. Port of `RefreshReadTests.cs`.

mod common;

use common::{Sandbox, oracle, run};
use sgd_core::StashEntry;
use std::path::Path;

/// The list the built-in engine reads, which must be the one of the stash reflog as Git lists it: every entry's commit,
/// the subject and the time, in Git's order.
fn stashes_as_git(repo: &Path) -> Vec<StashEntry> {
    // (the file's other tests read with this constructor too: an instance of another configuration would take libgit2's
    // search paths from them)
    let native = common::native([]);
    let location = native.open(repo).unwrap();
    let entries = native.stashes(&location).unwrap();
    assert_eq!(native.last_route("stash"), Some("native"), "the in-process route really answers");
    let gits = oracle::stashes(repo);
    assert!(!gits.is_empty(), "nothing to compare");
    let read: Vec<(String, String, i64)> =
        entries.iter().map(|e| (e.id.clone(), e.subject.clone(), e.created)).collect();
    assert_eq!(read, gits);
    assert!(entries.iter().enumerate().all(|(n, entry)| entry.index == n), "{entries:?}");
    entries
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

    let native = stashes_as_git(&repo);
    let shown: Vec<(&str, Option<&str>, bool)> =
        native.iter().map(|e| (e.message.as_str(), e.branch.as_deref(), e.is_work_in_progress)).collect();
    assert_eq!(shown.len(), 3, "{shown:?}");
    assert_eq!(shown[0], ("Only staged", Some("feature/x"), false));
    assert_eq!(shown[1], ("Ünïcødé: ファイル and a colon", None, false));
    assert_eq!(shown[2], ("Fix the login form", Some("main"), false));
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
    let native = stashes_as_git(&repo);
    assert!(native.iter().any(|entry| entry.message.contains("Packed")));

    run(&repo, &["stash", "clear"]);
    let git = common::native([]);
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
    let git = common::native([]);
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
    let git = common::native([]);
    let location = git.open(&repo).unwrap();
    assert_eq!(git.configured_author(Some(&location)).unwrap().identity.name, "Core Tests");
    run(&repo, &["switch", "--quiet", "-c", "work"]);
    assert_eq!(git.configured_author(Some(&location)).unwrap().identity.name, "Work Example");
}
