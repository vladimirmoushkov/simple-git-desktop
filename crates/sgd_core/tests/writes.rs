//! The local writes: stage, unstage, commit, branches, worktrees, undo, squash, conflicts, settings. The C# app covers
//! them in `SimpleGit.IntegrationTests` (`Program.cs`); these are the same scenarios against disposable repositories,
//! and every write is compared with what the equivalent `git` command leaves behind.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Change, ConflictSide, Git, GitError, Identity, Remote, RepositoryLocation};
use std::path::Path;

fn open(git: &Git, path: &Path) -> RepositoryLocation {
    git.open(path).unwrap()
}

/// The status entry of `path` (C#: `StatusFile`).
fn change(git: &Git, location: &RepositoryLocation, path: &str) -> Change {
    git.status(location)
        .unwrap()
        .changes
        .into_iter()
        .find(|change| change.path == path)
        .unwrap_or_else(|| panic!("{path} is not in the status"))
}

fn status_paths(git: &Git, location: &RepositoryLocation) -> Vec<String> {
    let mut paths: Vec<String> = git.status(location).unwrap().changes.into_iter().map(|c| c.path).collect();
    paths.sort();
    paths
}

/// Writes `path`, stages and commits it with Git (C#: `AddAndCommit`).
fn add_and_commit(sandbox: &Sandbox, repo: &Path, path: &str, message: &str) -> String {
    sandbox.write(repo, path, &format!("{message}\n"));
    run(repo, &["add", "--", path]);
    run(repo, &["commit", "--quiet", "-m", message]);
    run(repo, &["rev-parse", "HEAD"]).trim().to_string()
}

fn is_git_failure<T: std::fmt::Debug>(result: anyhow::Result<T>) -> bool {
    result.is_err_and(|error| error.downcast_ref::<GitError>().is_some())
}

/// Windows may name a temporary folder by its 8.3 short name where Git reports the long one (C#: `SamePath`).
fn same_path(left: &Path, right: &Path) -> bool {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => left == right,
    }
}

fn texts(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn initialize_creates_a_repository_whose_initial_branch_is_main() {
    let sandbox = Sandbox::new("initialize_creates_a_repository_whose_initial_branch_is_main");
    let git = common::native([]);
    let path = sandbox.path(&["main checkout"]);
    let location = git.initialize(&path).unwrap();
    assert!(same_path(location.worktree_path.as_deref().unwrap(), &path));
    assert!(!location.is_bare);
    assert_eq!(run(&path, &["symbolic-ref", "HEAD"]).trim(), "refs/heads/main");
    assert_eq!(git.resolve_tip(&location).unwrap(), None);
}

#[test]
fn stage_and_unstage_a_selection_in_an_unborn_repository() {
    let sandbox = Sandbox::new("stage_and_unstage_a_selection_in_an_unborn_repository");
    let git = common::native([]);
    let location = git.initialize(&sandbox.path(&["project"])).unwrap();
    let project = location.worktree_path.clone().unwrap();
    let file = "nested folder/zażółć test.cs";
    let second = "nested folder/file with spaces.txt";
    sandbox.write(&project, file, "// fixture\npublic class Example {}\n");
    sandbox.write(&project, second, "selection");

    let first = change(&git, &location, file);
    assert!(first.is_untracked);
    git.stage(&location, &[first, change(&git, &location, second)]).unwrap();
    let staged = git.status(&location).unwrap().changes;
    assert!(staged.len() == 2 && staged.iter().all(|c| c.is_staged()), "both selected paths are staged in one action");
    assert_eq!(run(&project, &["ls-files", "--stage"]).lines().count(), 2);

    git.unstage(&location, &staged).unwrap();
    assert!(git.status(&location).unwrap().changes.iter().all(|c| c.is_untracked));
    assert!(project.join(file).exists(), "unstaging in an unborn repository preserves working files");
    assert_eq!(run(&project, &["ls-files", "--stage"]), "");
}

#[test]
fn stage_and_unstage_take_a_renamed_files_old_path_along() {
    let sandbox = Sandbox::new("stage_and_unstage_take_a_renamed_files_old_path_along");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "old.txt", "content that is long enough to be recognised as a rename\n");
    sandbox.commit(&repo, "initial");
    run(&repo, &["mv", "old.txt", "new.txt"]);
    let location = open(&git, &repo);
    let renamed = change(&git, &location, "new.txt");
    assert_eq!((renamed.index_code, renamed.old_path.as_deref()), ('R', Some("old.txt")));

    git.unstage(&location, &[renamed]).unwrap();
    assert_eq!(status_paths(&git, &location), ["new.txt", "old.txt"]); // the old path went back with the new one
    assert_eq!(change(&git, &location, "old.txt").worktree_code, 'D');

    let both: Vec<Change> = git.status(&location).unwrap().changes;
    git.stage(&location, &both).unwrap();
    let staged = change(&git, &location, "new.txt");
    assert_eq!((staged.index_code, staged.old_path.as_deref()), ('R', Some("old.txt")));
}

#[test]
fn stage_and_unstage_need_at_least_one_file() {
    let sandbox = Sandbox::new("stage_and_unstage_need_at_least_one_file");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    let location = open(&git, &repo);
    assert!(git.stage(&location, &[]).is_err());
    assert!(git.unstage(&location, &[]).is_err());
}

#[test]
fn a_bare_repository_has_no_working_checkout_to_write_in() {
    let sandbox = Sandbox::new("a_bare_repository_has_no_working_checkout_to_write_in");
    let git = common::native([]);
    let bare = sandbox.path(&["bare.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", &bare.to_string_lossy()]);
    let location = open(&git, &bare);
    let file = Change {
        path: "a.txt".into(),
        old_path: None,
        index_code: '?',
        worktree_code: '?',
        is_untracked: true,
        is_unmerged: false,
        is_submodule: false,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    };
    let error = git.stage(&location, &[file]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Simple Git Desktop can't stage yet: the repository has no working folder (it is bare)."
    );
    assert!(git.switch(&location, "main", None, &Cancel::new()).is_err());
}

#[test]
fn commit_with_and_without_a_default_identity() {
    let sandbox = Sandbox::new("commit_with_and_without_a_default_identity");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    let location = open(&git, &repo);
    sandbox.write(&repo, "a.txt", "a\n");
    git.stage(&location, &[change(&git, &location, "a.txt")]).unwrap();
    git.commit(&location, "Initial commit\n\nBody line", None, None, &Cancel::new()).unwrap();
    assert_eq!(
        run(&repo, &["log", "-1", "--format=%an <%ae>%n%B"]).trim_end(),
        "Core Tests <core-tests@example.invalid>\nInitial commit\n\nBody line"
    );

    sandbox.write(&repo, "b.txt", "b\n");
    git.stage(&location, &[change(&git, &location, "b.txt")]).unwrap();
    let identity = Identity { name: "Selected Author".into(), email: "selected@example.invalid".into() };
    git.commit(&location, "Second", Some(&identity), None, &Cancel::new()).unwrap();
    assert_eq!(run(&repo, &["log", "-1", "--format=%an <%ae>"]).trim(), "Selected Author <selected@example.invalid>");

    // An incomplete identity is ignored, a blank message refused, and nothing staged is Git's own error.
    let incomplete = Identity { name: "Only A Name".into(), email: " ".into() };
    sandbox.write(&repo, "c.txt", "c\n");
    git.stage(&location, &[change(&git, &location, "c.txt")]).unwrap();
    git.commit(&location, "Third", Some(&incomplete), None, &Cancel::new()).unwrap();
    assert_eq!(run(&repo, &["log", "-1", "--format=%an"]).trim(), "Core Tests");
    assert!(git.commit(&location, "  ", None, None, &Cancel::new()).is_err());
    assert!(is_git_failure(git.commit(&location, "Nothing staged", None, None, &Cancel::new())));
    assert_eq!(git.count_commits(&location, &git.resolve_tip(&location).unwrap().unwrap()).unwrap(), 3);
}

#[test]
fn a_newline_in_an_identity_name_stays_in_the_name_and_injects_no_configuration() {
    let sandbox = Sandbox::new("a_newline_in_an_identity_name_stays_in_the_name_and_injects_no_configuration");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    let location = open(&git, &repo);
    // A hook that marks the commit had `core.hooksPath` reached Git as configuration of its own: the identity's name
    // carries it on the line after a newline, which a `git -c user.name=…` would read as a second entry.
    let hooks = sandbox.path(&["hooks"]);
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("pre-commit");
    std::fs::write(&hook, format!("#!/bin/sh\ntouch {}/marker\n", repo.display())).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    sandbox.write(&repo, "a.txt", "a\n");
    git.stage(&location, &[change(&git, &location, "a.txt")]).unwrap();
    let identity = Identity {
        name: format!("Evil\ncore.hooksPath={}", hooks.display()),
        email: "selected@example.invalid".into(),
    };
    git.commit(&location, "Initial", Some(&identity), None, &Cancel::new()).unwrap();
    assert!(!repo.join("marker").exists(), "the injected configuration must not run as Git configuration");
    // The name stays one line (Git keeps newlines out of identities) and the email is the identity's.
    let author = run(&repo, &["log", "-1", "--format=%an <%ae>"]).trim_end_matches('\n').to_string();
    assert!(!author.contains('\n'), "the identity's name must stay on one line: {author}");
    assert!(author.ends_with("<selected@example.invalid>"), "{author}");
}

#[test]
fn a_branch_name_git_would_read_as_an_option_is_refused() {
    let sandbox = Sandbox::new("a_branch_name_git_would_read_as_an_option_is_refused");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    add_and_commit(&sandbox, &repo, "a.txt", "one");
    let location = open(&git, &repo);
    // The name sits where `switch` and `worktree add` parse options; a leading dash is a flag to them.
    assert!(git.create_branch(&location, "-feature").is_err());
    assert!(git.create_branch(&location, "feature/ok").is_ok());
    let destination = sandbox.path(&["checkout"]);
    assert!(git.add_worktree(&location, &destination, "-main", None, None, &Cancel::new()).is_err());
    assert!(!destination.exists());
}

#[test]
fn switch_create_and_delete_branches() {
    let sandbox = Sandbox::new("switch_create_and_delete_branches");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    add_and_commit(&sandbox, &repo, "a.txt", "one");
    let location = open(&git, &repo);

    git.create_branch(&location, "feature/new").unwrap();
    assert_eq!(run(&repo, &["branch", "--show-current"]).trim(), "feature/new");
    git.switch(&location, "main", None, &Cancel::new()).unwrap();
    assert_eq!(run(&repo, &["branch", "--show-current"]).trim(), "main");
    assert!(git.branches(&location).unwrap().iter().any(|b| b.name == "feature/new"));

    git.delete_branch(&location, "feature/new").unwrap();
    assert!(!git.branches(&location).unwrap().iter().any(|b| b.name == "feature/new"));
    assert!(is_git_failure(git.delete_branch(&location, "main")), "a checked-out branch is protected from deletion");
    assert!(is_git_failure(git.switch(&location, "missing", None, &Cancel::new())));
}

#[test]
fn worktrees_add_lock_move_and_remove() {
    let sandbox = Sandbox::new("worktrees_add_lock_move_and_remove");
    let git = common::native([]);
    let main = sandbox.init("main checkout");
    add_and_commit(&sandbox, &main, "a.txt", "one");
    let location = open(&git, &main);
    let linked = sandbox.path(&["linked"]);
    git.add_worktree(&location, &linked, "feature", Some("main"), None, &Cancel::new()).unwrap();
    let linked_location = open(&git, &linked);

    let branches = git.branches(&location).unwrap();
    let occupied = branches.iter().find(|b| b.name == "main").unwrap().worktree_path.clone().unwrap();
    assert!(same_path(&occupied, &main));
    assert!(
        is_git_failure(git.switch(&linked_location, "main", None, &Cancel::new())),
        "Git prevents a duplicate branch checkout"
    );

    let feature =
        || git.worktrees(&location).unwrap().into_iter().find(|w| w.branch.as_deref() == Some("feature")).unwrap();
    git.lock_worktree(&location, &feature(), Some("A test lock")).unwrap();
    let locked = feature();
    assert!(locked.is_locked && locked.lock_reason.as_deref() == Some("A test lock"));
    assert!(is_git_failure(git.remove_worktree(&location, &locked)), "a locked checkout is protected from removal");
    git.unlock_worktree(&location, &locked).unwrap();
    git.lock_worktree(&location, &feature(), Some("  ")).unwrap(); // a blank reason locks without one
    assert!(feature().is_locked && feature().lock_reason.is_none_or(|reason| reason.is_empty()));
    git.unlock_worktree(&location, &feature()).unwrap();

    // Moving the worktree that is open runs the command from another checkout.
    let moved_path = sandbox.path(&["feature moved"]);
    git.move_worktree(&linked_location, &feature(), &moved_path).unwrap();
    let moved = open(&git, &moved_path);
    assert!(same_path(&moved.common_directory, &location.common_directory));
    assert!(!linked.exists());

    let moved_tree = feature();
    sandbox.write(&moved_path, "dirty.txt", "preserve this work");
    assert!(is_git_failure(git.remove_worktree(&location, &moved_tree)), "a dirty checkout is protected from removal");
    std::fs::remove_file(moved_path.join("dirty.txt")).unwrap();
    git.remove_worktree(&moved, &moved_tree).unwrap();
    assert_eq!(git.worktrees(&location).unwrap().len(), 1);
    assert!(!moved_path.exists());

    // Only a linked worktree can be moved, locked or removed.
    let main_tree = git.worktrees(&location).unwrap().remove(0);
    for result in [
        git.remove_worktree(&location, &main_tree),
        git.lock_worktree(&location, &main_tree, None),
        git.unlock_worktree(&location, &main_tree),
        git.move_worktree(&location, &main_tree, &sandbox.path(&["elsewhere"])),
    ] {
        assert_eq!(result.unwrap_err().downcast_ref::<GitError>().unwrap().message, "Choose a linked worktree.");
    }
}

#[test]
fn add_worktree_for_an_existing_branch() {
    let sandbox = Sandbox::new("add_worktree_for_an_existing_branch");
    let git = common::native([]);
    let main = sandbox.init("main");
    add_and_commit(&sandbox, &main, "a.txt", "one");
    run(&main, &["branch", "existing"]);
    let location = open(&git, &main);
    git.add_worktree(&location, &sandbox.path(&["checkout"]), "existing", None, None, &Cancel::new()).unwrap();
    assert_eq!(run(&sandbox.path(&["checkout"]), &["branch", "--show-current"]).trim(), "existing");
}

#[test]
fn read_pending_tip_and_count_commits() {
    let sandbox = Sandbox::new("read_pending_tip_and_count_commits");
    let git = common::native([]);
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", &remote.to_string_lossy()]);
    let repo = sandbox.init("repo");
    add_and_commit(&sandbox, &repo, "a.txt", "published");
    run(&repo, &["remote", "add", "origin", &remote.to_string_lossy()]);
    run(&repo, &["push", "--quiet", "-u", "origin", "main"]);
    let pushed = run(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    let local = add_and_commit(&sandbox, &repo, "b.txt", "local only");
    let location = open(&git, &repo);

    let tip = git.read_pending_tip(&location, &local, false, &Cancel::new()).unwrap().unwrap();
    assert_eq!((tip.id.as_str(), tip.subject.as_str()), (local.as_str(), "local only"));
    assert_eq!(tip.parents, std::slice::from_ref(&pushed));
    assert_eq!(tip.author, "Core Tests");
    assert_eq!(git.read_pending_tip(&location, &local, true, &Cancel::new()).unwrap().unwrap().id, local);
    assert!(
        git.read_pending_tip(&location, &pushed, true, &Cancel::new()).unwrap().is_none(),
        "a published commit is not pending"
    );
    assert!(git.read_pending_tip(&location, "main", false, &Cancel::new()).is_err(), "a full object ID is required");
    assert_eq!(git.count_commits(&location, &local).unwrap(), 2);
    assert_eq!(git.count_commits(&location, &pushed).unwrap(), 1);
}

#[test]
fn undo_of_the_first_commit_returns_its_files_to_unstaged() {
    let sandbox = Sandbox::new("undo_of_the_first_commit_returns_its_files_to_unstaged");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    let root = "Initial commit\n\nRoot message body";
    sandbox.write(&repo, "a.txt", "a\n");
    run(&repo, &["add", "a.txt"]);
    run(&repo, &["commit", "--quiet", "-m", root]);
    let location = open(&git, &repo);
    let initial = git.resolve_tip(&location).unwrap().unwrap();
    assert_eq!(git.read_messages(&location, std::slice::from_ref(&initial), &Cancel::new()).unwrap(), [root]);

    let undone = git.undo_commit_with_placement(&location, "main", &initial).unwrap();
    assert_eq!((undone.message.as_str(), undone.staged), (root, false));
    assert_eq!(git.resolve_tip(&location).unwrap(), None);
    assert!(change(&git, &location, "a.txt").is_untracked);
    assert_eq!(run(&repo, &["rev-parse", "ORIG_HEAD"]).trim(), initial);
    assert!(!repo.join(".git").join("index.lock").exists());
    let leftovers = std::fs::read_dir(repo.join(".git")).unwrap().flatten();
    assert!(leftovers.into_iter().all(|e| !e.file_name().to_string_lossy().contains("undo")));
}

#[test]
fn undo_with_a_clean_index_leaves_a_tracked_file_unstaged() {
    let sandbox = Sandbox::new("undo_with_a_clean_index_leaves_a_tracked_file_unstaged");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    let initial = add_and_commit(&sandbox, &repo, "a.txt", "initial");
    sandbox.write(&repo, "a.txt", "changed\n");
    run(&repo, &["commit", "--quiet", "-a", "-m", "Undo placement fixture"]);
    let location = open(&git, &repo);
    let tip = git.resolve_tip(&location).unwrap().unwrap();

    let undone = git.undo_commit_with_placement(&location, "main", &tip).unwrap();
    let a = change(&git, &location, "a.txt");
    assert!(!undone.staged && a.is_unstaged() && !a.is_staged());
    assert_eq!(git.resolve_tip(&location).unwrap().as_deref(), Some(initial.as_str()));
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap().replace("\r\n", "\n"), "changed\n");
    assert_eq!(git.undo_commit(&location, "main", &initial).unwrap(), "initial");
}

#[test]
fn undo_keeps_what_is_already_staged_and_refuses_a_stale_head() {
    let sandbox = Sandbox::new("undo_keeps_what_is_already_staged_and_refuses_a_stale_head");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    let base = add_and_commit(&sandbox, &repo, "a.txt", "base");
    let tip = add_and_commit(&sandbox, &repo, "b.txt", "second");
    let location = open(&git, &repo);

    sandbox.write(&repo, "draft.txt", "already staged\n");
    run(&repo, &["add", "draft.txt"]);
    let undone = git.undo_commit_with_placement(&location, "main", &tip).unwrap();
    assert!(undone.staged, "an index that already holds changes is kept as it is");
    assert_eq!(git.resolve_tip(&location).unwrap().as_deref(), Some(base.as_str()));
    // The index is left as it was: the undone commit's file stays staged next to the draft.
    let cached = run(&repo, &["diff", "--cached", "--name-only"]);
    assert_eq!(cached.lines().collect::<Vec<_>>(), ["b.txt", "draft.txt"]);
    assert!(change(&git, &location, "b.txt").is_staged());

    // A head that moved, or another branch, is refused and nothing changes.
    let stale = git.undo_commit(&location, "main", &tip).unwrap_err();
    assert_eq!(stale.downcast_ref::<GitError>().unwrap().exit_code, 1);
    assert!(git.undo_commit(&location, "other", &base).is_err());
    assert_eq!(git.resolve_tip(&location).unwrap().as_deref(), Some(base.as_str()));
    assert!(!repo.join(".git").join("index.lock").exists());
}

#[test]
fn squash_combines_consecutive_commits_and_replays_the_later_ones() {
    let sandbox = Sandbox::new("squash_combines_consecutive_commits_and_replays_the_later_ones");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    let base = add_and_commit(&sandbox, &repo, "base.txt", "base");
    run(&repo, &["checkout", "--quiet", "-b", "git-history-edit"]);
    let one = add_and_commit(&sandbox, &repo, "one.txt", "First to combine");
    let two = add_and_commit(&sandbox, &repo, "two.txt", "Second to combine");
    let three = add_and_commit(&sandbox, &repo, "three.txt", "Third to combine");
    // The later commit keeps its own author and dates through the replay.
    sandbox.write(&repo, "later.txt", "keep this later commit");
    run(&repo, &["add", "later.txt"]);
    common::run_with(
        &[
            ("GIT_AUTHOR_NAME", "Later Author"),
            ("GIT_AUTHOR_EMAIL", "later@example.invalid"),
            ("GIT_AUTHOR_DATE", "2024-03-04T05:06:07+02:00"),
            ("GIT_COMMITTER_DATE", "2024-03-04T05:06:08+02:00"),
        ],
        &repo,
        &["commit", "--quiet", "-m", "Later commit"],
    );
    let later = run(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    let location = open(&git, &repo);

    let skipping = [base.clone(), two.clone()];
    assert!(is_git_failure(git.squash_commits(&location, "git-history-edit", &later, &skipping, "Invalid", None)));
    assert_eq!(
        git.resolve_tip(&location).unwrap().as_deref(),
        Some(later.as_str()),
        "a rejected squash leaves the branch"
    );
    let messages = git.read_messages(&location, &[three.clone(), two.clone(), one.clone()], &Cancel::new()).unwrap();
    assert_eq!(messages, ["Third to combine", "Second to combine", "First to combine"]);

    sandbox.write(&repo, "preserve.txt", "already staged\n");
    run(&repo, &["add", "preserve.txt"]);
    let identity = Identity { name: "Selected Author".into(), email: "review-author@example.invalid".into() };
    let selection = [one.clone(), three.clone(), two.clone()];
    git.squash_commits(&location, "git-history-edit", &later, &selection, "Combine three", Some(&identity)).unwrap();

    let rewritten = git.resolve_tip(&location).unwrap().unwrap();
    assert_ne!(rewritten, later);
    let log = run(&repo, &["log", "--format=%H|%P|%an|%ae|%aI|%cI|%s", "-3"]);
    let rows: Vec<Vec<&str>> = log.lines().map(|l| l.split('|').collect()).collect();
    assert_eq!(rows[0][6], "Later commit");
    assert_eq!((rows[0][2], rows[0][3]), ("Later Author", "later@example.invalid"));
    assert_eq!((rows[0][4], rows[0][5]), ("2024-03-04T05:06:07+02:00", "2024-03-04T05:06:08+02:00"));
    let combined = rows[1][0].to_string();
    assert_eq!(rows[0][1], combined);
    assert_eq!((rows[1][6], rows[1][1], rows[1][2]), ("Combine three", base.as_str(), "Selected Author"));
    let tree = |commit: &str| run(&repo, &["rev-parse", &format!("{commit}^{{tree}}")]);
    assert_eq!(tree(&rewritten), tree(&later));
    assert_eq!(status_paths(&git, &location), ["preserve.txt"], "the staged draft survives");
    assert_eq!(run(&repo, &["reflog", "-1", "--format=%gs"]).trim(), "squash selected commits");

    // Undo returns the later commit's message and keeps its change staged; then the combined commit's.
    assert_eq!(git.undo_commit(&location, "git-history-edit", &rewritten).unwrap(), "Later commit");
    assert!(change(&git, &location, "later.txt").is_staged());
    assert_eq!(git.undo_commit(&location, "git-history-edit", &combined).unwrap(), "Combine three");
    let status = git.status(&location).unwrap();
    assert_eq!(status.head.as_deref(), Some(base.as_str()));
    assert_eq!(status.changes.len(), 5);
    assert!(status.changes.iter().all(|c| c.is_staged()));
    assert!(repo.join("two.txt").exists());
}

#[test]
fn squash_refuses_merges_selections_it_cannot_follow_and_a_stale_head() {
    let sandbox = Sandbox::new("squash_refuses_merges_selections_it_cannot_follow_and_a_stale_head");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    let base = add_and_commit(&sandbox, &repo, "base.txt", "base");
    let one = add_and_commit(&sandbox, &repo, "one.txt", "one");
    let two = add_and_commit(&sandbox, &repo, "two.txt", "two");
    let location = open(&git, &repo);
    assert!(git.squash_commits(&location, "main", &two, std::slice::from_ref(&one), "x", None).is_err());
    assert!(git.squash_commits(&location, "main", &two, &[one.clone(), two.clone()], " ", None).is_err());
    assert!(git.squash_commits(&location, "main", &two, &[one.clone(), "abc".into()], "x", None).is_err());
    let stale = git.squash_commits(&location, "main", &one, &[base.clone(), one.clone()], "x", None).unwrap_err();
    assert_eq!(stale.downcast_ref::<GitError>().unwrap().exit_code, 1);

    // A merge inside the replayed tail stops the squash.
    run(&repo, &["checkout", "--quiet", "-b", "side", &base]);
    add_and_commit(&sandbox, &repo, "side.txt", "side");
    run(&repo, &["checkout", "--quiet", "main"]);
    run(&repo, &["merge", "--quiet", "--no-ff", "--no-edit", "side"]);
    let merged = git.resolve_tip(&location).unwrap().unwrap();
    let error = git.squash_commits(&location, "main", &merged, &[base.clone(), one.clone()], "x", None).unwrap_err();
    assert!(error.to_string().starts_with("Squash across a merge"), "{error}");
    assert_eq!(git.resolve_tip(&location).unwrap().as_deref(), Some(merged.as_str()));
}

#[test]
fn merge_a_branch_fast_forward_into_the_checked_out_one() {
    let sandbox = Sandbox::new("merge_a_branch_fast_forward_into_the_checked_out_one");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    add_and_commit(&sandbox, &repo, "a.txt", "one");
    run(&repo, &["checkout", "--quiet", "-b", "feature"]);
    let feature = add_and_commit(&sandbox, &repo, "f.txt", "feature");
    run(&repo, &["checkout", "--quiet", "main"]);
    let location = open(&git, &repo);
    let head = git.resolve_tip(&location).unwrap().unwrap();
    assert!(
        git.merge_branch(&location, "other", &head, "feature", None, &Cancel::new()).is_err(),
        "the branch must be the checked-out one"
    );
    git.merge_branch(&location, "main", &head, "feature", None, &Cancel::new()).unwrap();
    assert_eq!(git.resolve_tip(&location).unwrap().as_deref(), Some(feature.as_str()));
    assert!(
        git.merge_branch(&location, "main", &head, "feature", None, &Cancel::new()).is_err(),
        "a stale head is refused"
    );
}

#[test]
fn prepare_remote_rewrite_records_the_lease_and_limits_the_difference() {
    let sandbox = Sandbox::new("prepare_remote_rewrite_records_the_lease_and_limits_the_difference");
    let git = common::native([]);
    let bare = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", &bare.to_string_lossy()]);
    let repo = sandbox.init("local");
    add_and_commit(&sandbox, &repo, "a.txt", "base");
    add_and_commit(&sandbox, &repo, "b.txt", "published");
    run(&repo, &["remote", "add", "origin", &bare.to_string_lossy()]);
    run(&repo, &["push", "--quiet", "-u", "origin", "main"]);
    let published = run(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    run(&repo, &["reset", "--quiet", "--hard", "HEAD~1"]);
    let rewritten = add_and_commit(&sandbox, &repo, "b.txt", "rewritten");
    let location = open(&git, &repo);

    let lease = git.prepare_remote_rewrite(&location, "main", &rewritten, &Cancel::new()).unwrap();
    assert_eq!(lease.branch, "main");
    assert_eq!((lease.remote.as_str(), lease.remote_ref.as_str()), ("origin", "refs/heads/main"));
    assert_eq!(lease.expected_remote_commit, published);
    assert_eq!(lease.local_commit, rewritten);
    assert_eq!(lease.push_url, run(&repo, &["remote", "get-url", "--push", "origin"]).trim());

    // No upstream, no fetched tracking branch, and too large a difference are each refused.
    run(&repo, &["checkout", "--quiet", "-b", "untracked"]);
    assert!(git.prepare_remote_rewrite(&location, "untracked", &rewritten, &Cancel::new()).is_err());
    run(&repo, &["checkout", "--quiet", "main"]);
    run(&repo, &["update-ref", "-d", "refs/remotes/origin/main"]);
    let unfetched = git.prepare_remote_rewrite(&location, "main", &rewritten, &Cancel::new()).unwrap_err();
    assert_eq!(unfetched.to_string(), "Fetch the remote branch before preparing a rewrite.");
    run(&repo, &["update-ref", "refs/remotes/origin/main", &published]);
    for index in 0..6 {
        add_and_commit(&sandbox, &repo, &format!("more{index}.txt"), &format!("more {index}"));
    }
    let head = run(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    let far = git.prepare_remote_rewrite(&location, "main", &head, &Cancel::new()).unwrap_err();
    assert!(far.to_string().starts_with("Remote rewrite is available for differences of up to 5 commits"), "{far}");
    assert!(sgd_core::is_small_remote_rewrite(5, 0) && !sgd_core::is_small_remote_rewrite(6, 0));
}

#[test]
fn take_conflict_side_resolves_with_ours_theirs_or_the_deletion() {
    let sandbox = Sandbox::new("take_conflict_side_resolves_with_ours_theirs_or_the_deletion");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "both.txt", "base\n");
    sandbox.write(&repo, "ours-deleted.txt", "base\n");
    sandbox.write(&repo, "theirs-deleted.txt", "base\n");
    sandbox.commit(&repo, "base");
    run(&repo, &["checkout", "--quiet", "-b", "side"]);
    sandbox.write(&repo, "both.txt", "theirs\n");
    sandbox.write(&repo, "ours-deleted.txt", "theirs changed\n");
    run(&repo, &["rm", "--quiet", "theirs-deleted.txt"]);
    sandbox.commit(&repo, "side");
    run(&repo, &["checkout", "--quiet", "main"]);
    sandbox.write(&repo, "both.txt", "ours\n");
    run(&repo, &["rm", "--quiet", "ours-deleted.txt"]);
    sandbox.write(&repo, "theirs-deleted.txt", "ours changed\n");
    sandbox.commit(&repo, "main");
    let merge = common::command().current_dir(&repo).args(["merge", "--no-edit", "side"]).output().unwrap();
    assert!(!merge.status.success(), "the merge conflicts");
    let location = open(&git, &repo);
    assert_eq!(git.status(&location).unwrap().changes.iter().filter(|c| c.is_unmerged).count(), 3);

    git.take_conflict_side(&location, "both.txt", ConflictSide::Theirs, &Cancel::new()).unwrap();
    assert_eq!(std::fs::read_to_string(repo.join("both.txt")).unwrap().replace("\r\n", "\n"), "theirs\n");
    git.take_conflict_side(&location, "ours-deleted.txt", ConflictSide::Ours, &Cancel::new()).unwrap(); // ours deleted it
    assert!(!repo.join("ours-deleted.txt").exists());
    git.take_conflict_side(&location, "theirs-deleted.txt", ConflictSide::Theirs, &Cancel::new()).unwrap(); // theirs deleted it
    assert!(!repo.join("theirs-deleted.txt").exists());

    let status = git.status(&location).unwrap();
    assert!(status.changes.iter().all(|c| !c.is_unmerged), "every conflict is resolved and staged");
    assert_eq!(run(&repo, &["ls-files", "--unmerged"]), "");
    assert_eq!(run(&repo, &["ls-files"]).lines().collect::<Vec<_>>(), ["both.txt"]);
    let error = git.take_conflict_side(&location, "both.txt", ConflictSide::Ours, &Cancel::new()).unwrap_err();
    assert_eq!(error.to_string(), "both.txt has no conflict to resolve.");
    assert!(git.take_conflict_side(&location, "", ConflictSide::Ours, &Cancel::new()).is_err());
}

#[test]
fn configured_author_reports_the_scope_of_each_part() {
    let sandbox = Sandbox::new("configured_author_reports_the_scope_of_each_part");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    let location = open(&git, &repo);
    let author = git.configured_author(Some(&location)).unwrap();
    assert_eq!(author.identity, Identity { name: "Core Tests".into(), email: "core-tests@example.invalid".into() });
    assert_eq!((author.name_scope.as_deref(), author.email_scope.as_deref()), (Some("global"), Some("global")));

    run(&repo, &["config", "user.email", "local@example.invalid"]);
    let author = git.configured_author(Some(&location)).unwrap();
    assert_eq!(author.identity.email, "local@example.invalid");
    assert_eq!((author.name_scope.as_deref(), author.email_scope.as_deref()), (Some("global"), Some("local")));
    assert_eq!(git.configured_identity(Some(&location)).unwrap().email, "local@example.invalid");
    assert_eq!(git.configured_author(None).unwrap().identity.email, "core-tests@example.invalid");
}

#[test]
fn the_version_is_the_first_line_git_prints() {
    let git = common::git();
    assert!(git.read_version().unwrap().starts_with("git version "));
    git.validate_executable().unwrap();
}

#[test]
fn remotes_are_read_without_credentials_and_saved_with_their_account() {
    let sandbox = Sandbox::new("remotes_are_read_without_credentials_and_saved_with_their_account");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    let location = open(&git, &repo);
    let remote =
        |name: &str, url: &str, account: &str| Remote { name: name.into(), url: url.into(), account: account.into() };
    // G2 owner decision (commit 6f23ac6): a remote URL is kept as typed, so the host's capitals stay. BUILD004
    // lowercased the host (`https://casey@example.com/...`). If the owner chooses BUILD004's normalisation, this test
    // and 6f23ac6 are reverted together.
    git.save_remote(&location, &remote("origin", "https://Example.com/team/app.git", "casey"), true).unwrap();
    assert_eq!(run(&repo, &["remote", "get-url", "origin"]).trim(), "https://casey@Example.com/team/app.git");
    let read = git.get_remote(&location, "origin").unwrap();
    assert_eq!((read.url.as_str(), read.account.as_str()), ("https://Example.com/team/app.git", "casey"));

    git.save_remote(&location, &remote("origin", "https://example.com/team/other.git", ""), false).unwrap();
    assert_eq!(run(&repo, &["remote", "get-url", "origin"]).trim(), "https://example.com/team/other.git");
    git.save_remote(&location, &remote("ssh", "git@example.com:team/app.git", ""), true).unwrap();
    let ssh = git.get_remote(&location, "ssh").unwrap();
    assert_eq!((ssh.url.as_str(), ssh.account.as_str()), ("git@example.com:team/app.git", ""));
    let refused = |url: &str, account: &str| git.save_remote(&location, &remote("x", url, account), true).is_err();
    assert!(refused("git@example.com:team/app.git", "casey"));
    assert!(refused("https://user:pass@example.com/x.git", ""));
    assert!(refused("https://example.com/x.git?token=1", ""));
    assert!(refused(" ", ""));
    assert!(git.get_remote(&location, "missing").is_err());
}

#[test]
fn history_search_arguments() {
    let sandbox = Sandbox::new("history_search_arguments");
    let git = common::git();
    let repo = sandbox.init("repo");
    let tip = add_and_commit(&sandbox, &repo, "a.txt", "fix the parser");
    let location = open(&git, &repo);
    assert_eq!(git.history_arguments(&location, &tip, None).unwrap(), std::slice::from_ref(&tip));
    assert_eq!(git.history_arguments(&location, &tip, Some("  ")).unwrap(), std::slice::from_ref(&tip));
    assert_eq!(git.history_arguments(&location, &tip, Some(&tip[..10])).unwrap(), texts(&["--max-count=1", &tip]));
    let words = git.history_arguments(&location, &tip, Some("fix parser fix")).unwrap();
    assert_eq!(&words[..3], ["--extended-regexp", "--regexp-ignore-case", "--all-match"]);
    assert_eq!(words.len(), 3 + 2 + 1, "repeated words are searched once");
    assert_eq!(words.last().unwrap(), &tip);
    assert!(words[3].starts_with("--grep=fix") && words[4].starts_with("--grep=(parser|"));
    let symbols = git.history_arguments(&location, &tip, Some("*** ???")).unwrap();
    assert_eq!(symbols, texts(&["--fixed-strings", "--regexp-ignore-case", "--grep=*** ???", &tip]));
    // The pattern finds a commit despite one typing mistake.
    let mut args = texts(&["log", "--format=%s"]);
    args.extend(git.history_arguments(&location, &tip, Some("parsre")).unwrap());
    let found = run(&repo, &args.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(found.trim(), "fix the parser");
}

#[test]
fn layout_locates_plain_checkouts_and_linked_worktrees_without_git() {
    let sandbox = Sandbox::new("layout_locates_plain_checkouts_and_linked_worktrees_without_git");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    add_and_commit(&sandbox, &repo, "a.txt", "one");
    let location = sgd_core::layout::locate(&repo).unwrap();
    let opened = open(&git, &repo);
    assert!(same_path(&location.git_directory, &opened.git_directory));
    assert!(same_path(location.worktree_path.as_deref().unwrap(), opened.worktree_path.as_deref().unwrap()));
    assert!(!location.is_bare);

    let linked = sandbox.path(&["linked"]);
    run(&repo, &["worktree", "add", "--quiet", "-b", "feature", &linked.to_string_lossy()]);
    let located = sgd_core::layout::locate(&linked).unwrap();
    let opened = open(&git, &linked);
    assert!(same_path(located.worktree_path.as_deref().unwrap(), opened.worktree_path.as_deref().unwrap()));
    assert!(same_path(&located.common_directory, &opened.common_directory));
    assert!(same_path(&located.git_directory, &opened.git_directory));

    assert!(sgd_core::layout::locate(&sandbox.path(&["nothing here"])).is_none());
    sandbox.write(&repo, "plain/.git", "gitdir: nowhere\n");
    assert!(sgd_core::layout::locate(&repo.join("plain")).is_none());
}

#[test]
fn a_cancelled_token_stops_a_write_before_it_starts() {
    let sandbox = Sandbox::new("a_cancelled_token_stops_a_write_before_it_starts");
    let git = common::native([]);
    let repo = sandbox.init("repo");
    add_and_commit(&sandbox, &repo, "a.txt", "one");
    run(&repo, &["branch", "other"]);
    let location = open(&git, &repo);

    // Cancelled before it starts: nothing runs, and the error is the cancellation.
    let cancelled = Cancel::new();
    cancelled.cancel();
    let error = git.switch(&location, "other", None, &cancelled).unwrap_err();
    assert!(sgd_core::is_cancelled(&error), "{error}");
    assert_eq!(run(&repo, &["branch", "--show-current"]).trim(), "main");
    assert!(sgd_core::is_cancelled(&git.read_pending_tip(&location, &"0".repeat(40), false, &cancelled).unwrap_err()));
    assert!(sgd_core::is_cancelled(&git.read_messages(&location, &["0".repeat(40)], &cancelled).unwrap_err()));

    git.switch(&location, "other", None, &Cancel::new()).unwrap();
    assert_eq!(run(&repo, &["branch", "--show-current"]).trim(), "other");
}
