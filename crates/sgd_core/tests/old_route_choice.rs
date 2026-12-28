//! Goes with the command route: these tests are about that route, or need the old mixed mode, a command Git whose reads go
//! in-process. That mode declines in a process where the built-in engine has run, so they stand in a program of their own.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, ReadOptions, ReadRoute, RepositoryStatus};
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

/// The abort of a merge that says what is lost with it: the edition that starts Git has neither the count nor the abort, for
/// that would not look at what was confirmed.
#[test]
fn a_merge_is_not_counted_or_aborted_by_name() {
    let sandbox = Sandbox::new("old_route_abort_merge");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "base\n");
    sandbox.commit(&repo, "base");
    run(&repo, &["switch", "-q", "-c", "side"]);
    sandbox.write(&repo, "a.txt", "side\n");
    sandbox.commit(&repo, "side");
    run(&repo, &["switch", "-q", "main"]);
    sandbox.write(&repo, "a.txt", "main\n");
    sandbox.commit(&repo, "main");
    let merge = common::command().current_dir(&repo).args(["merge", "-q", "side"]).output().expect("start git");
    assert_eq!(merge.status.code(), Some(1), "fixture: a conflict");
    let files =
        || ["a.txt", ".git/index", ".git/MERGE_HEAD", ".git/HEAD"].map(|name| std::fs::read(repo.join(name)).unwrap());
    let (git, start) = (common::git(), files());
    let location = git.open(&repo).expect("open");
    let counted = git.count_lost_with_merge(&location).map(drop);
    for outcome in [counted, git.abort_merge(&location, &["a.txt".into()], None, &Cancel::new()).map(drop)] {
        let error = outcome.unwrap_err();
        assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
        assert!(error.to_string().contains("only the built-in engine"), "{error:#}");
    }
    assert_eq!(files(), start);
}

/// The in-process read of a command Git's instance reports what the command route reports for the same checkout.
#[test]
fn the_in_process_status_reports_what_the_command_route_reports() {
    let sandbox = Sandbox::new("the_in_process_status_reports_what_the_command_route_reports");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "Initial commit");
    sandbox.write(&repo, "a.txt", "edited\n");
    // The edit was made in the second the index was written: such a "racy" file makes the in-process read give way to the
    // command route when the machine is slow. An index stamped later than the file makes the first read a plain one.
    let index = std::fs::File::options().write(true).open(repo.join(".git").join("index")).unwrap();
    index.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30)).unwrap();
    drop(index);
    let git = common::git();
    let mut options = git.read_options();
    options.status = ReadRoute::Native;
    git.set_read_options(options);
    git.locations().confirmed();
    let location = git.open(&repo).unwrap();
    let read = git.status(&location).unwrap();
    assert_eq!(git.last_route("status"), Some("native"), "the in-process read answered");
    assert_eq!(read.submodule_content, git.status_command(&location).unwrap().submodule_content);
    assert!(!read.submodule_content);
}
