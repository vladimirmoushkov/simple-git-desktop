//! Stash list, push, apply (with the --index fallback and conflicts), drop and a stash's files, against Git.
//! Port of `StashTests.cs` (the subject parsing cases are unit tests in `src/stash.rs`).

mod common;

use common::Sandbox;
use sgd_core::{Cancel, DiffKind, Git, GitError, PatchLineKind, RepositoryLocation, STASH_LIST_CHANGED};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

fn open(repo: &Path) -> (Git, RepositoryLocation) {
    let git = common::native([]);
    let location = git.open(repo).expect("open");
    (git, location)
}

/// As [`open`], over a command Git: the built-in engine refuses to apply this stash, by name.
/// (command route: goes with it)
fn open_on_the_route(repo: &Path) -> (sgd_core::Git, RepositoryLocation) {
    let git = common::git();
    let location = git.open(repo).expect("open");
    (git, location)
}

fn status(repo: &Path) -> String {
    common::run(repo, &["status", "--porcelain=v1", "--untracked-files=all"])
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("read").replace("\r\n", "\n")
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

fn git_error(error: &anyhow::Error) -> &GitError {
    error.downcast_ref::<GitError>().unwrap_or_else(|| panic!("not a GitError: {error:?}"))
}

#[test]
fn stashes_list_newest_first_with_branch_message_and_time() {
    let sandbox = Sandbox::new("stashes_list_newest_first_with_branch_message_and_time");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    let base_commit = sandbox.commit(&repo, "Base commit");
    let (git, location) = open(&repo);
    assert!(git.stashes(&location).unwrap().is_empty());

    sandbox.write(&repo, "a.txt", "a\nb\n");
    let first = git.stash(&location, Some("Fix the login form"), true, &Cancel::new()).unwrap();
    assert!(first.created);
    common::run(&repo, &["switch", "--quiet", "-c", "feature/x"]);
    sandbox.write(&repo, "a.txt", "a\nc\n");
    sandbox.write(&repo, "new.txt", "new\n");
    let before = now() - 60;
    let second = git.stash(&location, None, true, &Cancel::new()).unwrap();
    assert!(second.created);

    let stashes = git.stashes(&location).unwrap();
    assert_eq!(stashes.len(), 2);
    let newest = &stashes[0];
    assert_eq!((newest.index, newest.name(), Some(newest.id.clone())), (0, "stash@{0}".to_string(), second.id));
    assert_eq!((newest.branch.as_deref(), newest.is_work_in_progress), (Some("feature/x"), true));
    assert_eq!(newest.message, format!("{} Base commit", &base_commit[..7]));
    assert_eq!(newest.base_id(), base_commit);
    assert!(newest.untracked_id().is_some(), "the untracked file went with it (--include-untracked)");
    assert!((before..=now() + 60).contains(&newest.created));
    let older = &stashes[1];
    assert_eq!(
        (
            older.index,
            older.name(),
            Some(older.id.clone()),
            older.branch.as_deref(),
            older.message.as_str(),
            older.is_work_in_progress
        ),
        (1, "stash@{1}".to_string(), first.id, Some("main"), "Fix the login form", false)
    );
    let files = |stash| -> Vec<(String, char, bool)> {
        git.stash_changes(&location, stash).unwrap().into_iter().map(|f| (f.path, f.code, f.is_untracked)).collect()
    };
    // Git 2.46 records an empty untracked-files commit for --include-untracked even when there were none.
    assert_eq!(files(older), [("a.txt".to_string(), 'M', false)]);
    assert_eq!(files(newest), [("a.txt".to_string(), 'M', false), ("new.txt".to_string(), 'A', true)]);
    assert_eq!(common::run(&repo, &["rev-parse", "stash@{1}"]).trim(), older.id);
    assert_eq!(status(&repo), "");
}

#[test]
fn the_stash_list_is_the_one_git_lists() {
    let sandbox = Sandbox::new("the_native_and_the_command_route_list_the_same_stashes");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "Base");
    let (git, location) = open(&repo);
    for name in ["One", "Two", "Three"] {
        sandbox.write(&repo, "a.txt", &format!("{name}\n"));
        assert!(git.stash(&location, Some(name), true, &Cancel::new()).unwrap().created);
    }
    let stashes = git.stashes(&location).unwrap();
    let read: Vec<(String, String, i64)> =
        stashes.iter().map(|e| (e.id.clone(), e.subject.clone(), e.created)).collect();
    assert_eq!(read, common::oracle::stashes(&repo));
    assert_eq!(stashes.len(), 3);
    // Windows reads the reflog in-process; elsewhere the route depends on Git's locations, so only the answers must agree.
    if cfg!(windows) {
        assert_eq!(git.last_route("stash"), Some("native"));
    }
}

#[test]
fn nothing_to_stash_is_a_result_not_an_error() {
    let sandbox = Sandbox::new("nothing_to_stash_is_a_result_not_an_error");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "change");
    let (git, location) = open(&repo);
    let result = git.stash(&location, Some("Nothing here"), true, &Cancel::new()).unwrap();
    assert!(!result.created);
    assert_eq!(result.id, None);
    assert!(git.stashes(&location).unwrap().is_empty());
}

#[test]
fn an_untracked_only_stash_lists_its_files_as_added_and_compares_them() {
    let sandbox = Sandbox::new("an_untracked_only_stash_lists_its_files_as_added_and_compares_them");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "change");
    sandbox.write(&repo, "notes/todo.txt", "write the tests\n");
    sandbox.write(&repo, "scratch.txt", "scratch\n");
    let (git, location) = open(&repo);

    assert!(git.stash(&location, Some("Only new files"), true, &Cancel::new()).unwrap().created);
    assert_eq!(status(&repo), "");
    let stashes = git.stashes(&location).unwrap();
    assert_eq!(stashes.len(), 1);
    let stash = &stashes[0];
    assert!(stash.untracked_id().is_some());
    let files = git.stash_changes(&location, stash).unwrap();
    let mut listed: Vec<(String, char, bool)> =
        files.iter().map(|f| (f.path.clone(), f.code, f.is_untracked)).collect();
    listed.sort();
    assert_eq!(listed, [("notes/todo.txt".to_string(), 'A', true), ("scratch.txt".to_string(), 'A', true)]);

    let todo = files.iter().find(|f| f.path == "notes/todo.txt").unwrap();
    let request = Git::stash_diff_request(&location, stash, todo);
    let lines = git.patch(&location, &request).unwrap();
    assert!(lines.iter().any(|line| line.kind == PatchLineKind::Added && line.text == "+write the tests"));
    assert_eq!(git.side_text(&location, &request, true).unwrap().as_deref(), Some("write the tests\n"));
    assert_eq!(git.side_text(&location, &request, false).unwrap(), None); // the old side: there is none
}

#[test]
fn stash_files_combine_tracked_changes_and_untracked_files_and_compare_against_the_base() {
    let sandbox = Sandbox::new("stash_files_combine_tracked_changes_and_untracked_files_and_compare_against_the_base");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "src/app.cs", "class App\n{\n}\n");
    sandbox.write(&repo, "old.txt", "old\n");
    sandbox.commit(&repo, "change");
    sandbox.write(&repo, "src/app.cs", "class App\n{\n    int x;\n}\n");
    std::fs::remove_file(repo.join("old.txt")).unwrap();
    sandbox.write(&repo, "added.txt", "added\n");
    let (git, location) = open(&repo);
    assert!(git.stash(&location, Some("Mixed"), true, &Cancel::new()).unwrap().created);
    let stash = git.stashes(&location).unwrap().remove(0);

    let files = git.stash_changes(&location, &stash).unwrap();
    let listed: Vec<(&str, char, bool)> = files.iter().map(|f| (f.path.as_str(), f.code, f.is_untracked)).collect();
    assert_eq!(listed, [("old.txt", 'D', false), ("src/app.cs", 'M', false), ("added.txt", 'A', true)]);
    let app = files.iter().find(|f| f.path == "src/app.cs").unwrap();
    let request = Git::stash_diff_request(&location, &stash, app);
    assert_eq!(
        (request.kind, request.commit.as_deref(), request.parent.as_deref()),
        (DiffKind::Commit, Some(stash.id.as_str()), Some(stash.base_id()))
    );
    assert_eq!(git.side_text(&location, &request, false).unwrap().as_deref(), Some("class App\n{\n}\n"));
    assert_eq!(git.side_text(&location, &request, true).unwrap().as_deref(), Some("class App\n{\n    int x;\n}\n"));
}

#[test]
fn apply_restores_staged_and_unstaged_changes_and_keeps_the_stash() {
    let sandbox = Sandbox::new("apply_restores_staged_and_unstaged_changes_and_keeps_the_stash");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "staged.txt", "1\n");
    sandbox.write(&repo, "loose.txt", "1\n");
    sandbox.commit(&repo, "change");
    sandbox.write(&repo, "staged.txt", "2\n");
    common::run(&repo, &["add", "staged.txt"]);
    sandbox.write(&repo, "loose.txt", "2\n");
    let (git, location) = open(&repo);
    assert!(git.stash(&location, Some("Half staged"), true, &Cancel::new()).unwrap().created);
    let stash = git.stashes(&location).unwrap().remove(0);

    let result = git.apply_stash(&location, &stash, false, &Cancel::new()).unwrap();
    assert_eq!((result.index_restored, result.has_conflicts(), result.dropped), (true, false, false));
    let mut lines: Vec<String> = status(&repo).lines().map(String::from).collect();
    lines.sort();
    lines.reverse();
    assert_eq!(lines, ["M  staged.txt", " M loose.txt"]);
    assert_eq!(git.stashes(&location).unwrap().len(), 1);
}

#[test]
fn apply_without_the_staged_state_when_git_cannot_restore_the_index() {
    let sandbox = Sandbox::new("apply_without_the_staged_state_when_git_cannot_restore_the_index");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "f.txt", "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n");
    sandbox.commit(&repo, "change");
    // Staged: line 1; unstaged on top: line 9.
    sandbox.write(&repo, "f.txt", "ONE\n2\n3\n4\n5\n6\n7\n8\n9\n10\n");
    common::run(&repo, &["add", "f.txt"]);
    sandbox.write(&repo, "f.txt", "ONE\n2\n3\n4\n5\n6\n7\n8\nNINE\n10\n");
    let (git, location) = open_on_the_route(&repo);
    assert!(git.stash(&location, Some("Staged line one"), true, &Cancel::new()).unwrap().created);
    // Line 4 changes in HEAD: the staged patch's context no longer matches, a three-way merge still applies cleanly.
    sandbox.write(&repo, "f.txt", "1\n2\n3\nFOUR\n5\n6\n7\n8\n9\n10\n");
    sandbox.commit(&repo, "Change line four");
    let stash = git.stashes(&location).unwrap().remove(0);

    let result = git.apply_stash(&location, &stash, true, &Cancel::new()).unwrap();
    assert_eq!((result.index_restored, result.has_conflicts(), result.dropped), (false, false, true));
    assert_eq!(read(&repo.join("f.txt")), "ONE\n2\n3\nFOUR\n5\n6\n7\n8\nNINE\n10\n");
    assert_eq!(status(&repo), " M f.txt\n");
    assert!(git.stashes(&location).unwrap().is_empty());
}

#[test]
fn a_conflict_is_reported_with_its_paths_and_keeps_the_stash() {
    let sandbox = Sandbox::new("a_conflict_is_reported_with_its_paths_and_keeps_the_stash");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "f.txt", "1\n2\n3\n");
    sandbox.write(&repo, "g.txt", "g\n");
    sandbox.commit(&repo, "change");
    sandbox.write(&repo, "f.txt", "1\nTWO from the stash\n3\n");
    sandbox.write(&repo, "g.txt", "g\ng2\n");
    let (git, location) = open(&repo);
    assert!(git.stash(&location, Some("Conflicting"), true, &Cancel::new()).unwrap().created);
    sandbox.write(&repo, "f.txt", "1\nTWO from HEAD\n3\n");
    sandbox.commit(&repo, "Change line two");
    let stash = git.stashes(&location).unwrap().remove(0);

    let result = git.apply_stash(&location, &stash, true, &Cancel::new()).unwrap();
    assert_eq!(result.conflicts, ["f.txt"]);
    assert!(!result.dropped);
    assert!(status(&repo).contains("UU f.txt"));
    assert_eq!(git.stashes(&location).unwrap()[0].id, stash.id);

    // A second apply over the unmerged files is refused before Git runs.
    let refused = git.apply_stash(&location, &stash, false, &Cancel::new()).unwrap_err();
    assert!(refused.to_string().contains("Resolve the conflicts"), "{refused}");
}

#[test]
fn local_changes_in_the_way_are_an_error_and_change_nothing() {
    let sandbox = Sandbox::new("local_changes_in_the_way_are_an_error_and_change_nothing");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "g.txt", "g\n");
    sandbox.commit(&repo, "change");
    sandbox.write(&repo, "g.txt", "g\nstashed\n");
    let (git, location) = open(&repo);
    assert!(git.stash(&location, Some("Edit g"), true, &Cancel::new()).unwrap().created);
    sandbox.write(&repo, "g.txt", "g\nlocal\n");
    let stash = git.stashes(&location).unwrap().remove(0);

    let error = git.apply_stash(&location, &stash, true, &Cancel::new()).unwrap_err();
    assert!(error.to_string().contains("would be overwritten"), "{error}");
    assert_eq!(read(&repo.join("g.txt")), "g\nlocal\n");
    assert_eq!(git.stashes(&location).unwrap().len(), 1);
}

#[test]
fn a_changed_stash_list_is_refused_by_commit_id() {
    let sandbox = Sandbox::new("a_changed_stash_list_is_refused_by_commit_id");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "change");
    let (git, location) = open(&repo);
    sandbox.write(&repo, "a.txt", "first\n");
    git.stash(&location, Some("First"), true, &Cancel::new()).unwrap();
    let seen = git.stashes(&location).unwrap().remove(0);
    // Another stash is made elsewhere (a terminal, another worktree): stash@{0} is now a different commit.
    sandbox.write(&repo, "a.txt", "second\n");
    common::run(&repo, &["stash", "push", "--quiet", "-m", "Second"]);

    let apply = git.apply_stash(&location, &seen, false, &Cancel::new()).unwrap_err();
    assert_eq!(git_error(&apply).message, STASH_LIST_CHANGED);
    let drop = git.drop_stash(&location, &seen, &Cancel::new()).unwrap_err();
    assert_eq!(git_error(&drop).message, STASH_LIST_CHANGED);
    assert_eq!(status(&repo), "");
    assert_eq!(git.stashes(&location).unwrap().len(), 2);

    // The re-read entry (now stash@{1}) applies and drops.
    let again = git.stashes(&location).unwrap().into_iter().find(|s| s.id == seen.id).unwrap();
    assert_eq!(again.index, 1);
    let result = git.apply_stash(&location, &again, true, &Cancel::new()).unwrap();
    assert!(result.dropped);
    assert_eq!(read(&repo.join("a.txt")), "first\n");
    let rest = git.stashes(&location).unwrap();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].message, "Second");
}

#[test]
fn drop_removes_only_that_stash() {
    let sandbox = Sandbox::new("drop_removes_only_that_stash");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "change");
    let (git, location) = open(&repo);
    for name in ["One", "Two", "Three"] {
        sandbox.write(&repo, "a.txt", &format!("{name}\n"));
        git.stash(&location, Some(name), true, &Cancel::new()).unwrap();
    }
    let stashes = git.stashes(&location).unwrap();
    git.drop_stash(&location, &stashes[1], &Cancel::new()).unwrap();
    let messages: Vec<String> = git.stashes(&location).unwrap().into_iter().map(|s| s.message).collect();
    assert_eq!(messages, ["Three", "One"]);
}

#[test]
fn a_detached_head_stash_has_no_branch() {
    let sandbox = Sandbox::new("a_detached_head_stash_has_no_branch");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "change");
    common::run(&repo, &["switch", "--quiet", "--detach"]);
    let (git, location) = open(&repo);
    sandbox.write(&repo, "a.txt", "detached\n");
    assert!(git.stash(&location, None, true, &Cancel::new()).unwrap().created);
    sandbox.write(&repo, "a.txt", "detached again\n");
    assert!(git.stash(&location, Some("On a detached HEAD"), true, &Cancel::new()).unwrap().created);

    let stashes = git.stashes(&location).unwrap();
    let described: Vec<(Option<&str>, &str, bool)> =
        stashes.iter().map(|s| (s.branch.as_deref(), s.message.as_str(), s.is_work_in_progress)).collect();
    assert_eq!(described, [(None, "On a detached HEAD", false), (None, stashes[1].message.as_str(), true)]);
    let result = git.apply_stash(&location, &stashes[0], true, &Cancel::new()).unwrap();
    assert!(result.dropped);
    assert_eq!(read(&repo.join("a.txt")), "detached again\n");
}

#[test]
fn stashes_are_shared_by_every_worktree_and_the_stamp_follows_them() {
    let sandbox = Sandbox::new("stashes_are_shared_by_every_worktree_and_the_stamp_follows_them");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "change");
    let linked = sandbox.path(&["linked"]);
    common::run(&repo, &["worktree", "add", "--quiet", "-b", "feature/linked", linked.to_str().unwrap()]);
    let git = common::native([]);
    let main = git.open(&repo).unwrap();
    let other = git.open(&linked).unwrap();
    let stamp = git.read_stash_stamp(&main);
    assert_eq!(stamp, git.read_stash_stamp(&other));

    sandbox.write(&linked, "a.txt", "from the linked worktree\n");
    assert!(git.stash(&other, Some("Linked work"), true, &Cancel::new()).unwrap().created);
    assert_ne!(stamp, git.read_stash_stamp(&main));
    assert_eq!(git.read_stash_stamp(&main), git.read_stash_stamp(&other));
    let seen = git.stashes(&main).unwrap().remove(0);
    assert_eq!((seen.branch.as_deref(), seen.message.as_str()), (Some("feature/linked"), "Linked work"));

    // Applied in the main checkout.
    let result = git.apply_stash(&main, &seen, false, &Cancel::new()).unwrap();
    assert!(!result.has_conflicts());
    assert_eq!(read(&repo.join("a.txt")), "from the linked worktree\n");
}

#[test]
fn a_bare_repository_has_no_stash_list() {
    let sandbox = Sandbox::new("a_bare_repository_has_no_stash_list");
    let bare = sandbox.path(&["bare.git"]);
    common::run(&sandbox.root, &["init", "--quiet", "--bare", bare.to_str().unwrap()]);
    let (git, location) = open(&bare);
    assert!(location.is_bare);
    assert!(git.stashes(&location).unwrap().is_empty());
    let error = git.stash(&location, Some("nothing"), true, &Cancel::new()).unwrap_err();
    assert_eq!(git_error(&error).message, "Select a working checkout.");
}
