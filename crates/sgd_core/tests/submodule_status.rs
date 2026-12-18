//! The workspace status leaves the submodules' content out (no status inside each submodule) and
//! `has_changes_inside` reads it per submodule. Together they must give Git's recursive answer. Port of
//! `SubmoduleStatusTests.cs`.
//!
//! The comparison is made on Git's own porcelain output and on the changes' paths and codes; the `Change` flags
//! (`changed_inside`, `commit_moved`, the object IDs) have a test of their own at the end.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, RepositoryLocation};
use std::path::{Path, PathBuf};

/// A superproject with three initialized submodules (lib-a, lib-b, lib-c) and one that is not (lib-d).
fn superproject(sandbox: &Sandbox) -> PathBuf {
    let sup = sandbox.init("super");
    sandbox.write(&sup, "README.md", "super\n");
    let mut gitmodules = String::new();
    // Repositories made in place and added as gitlinks with a .gitmodules entry: what `git submodule add` leaves,
    // without its clone (many processes each on a loaded machine).
    for name in ["lib-a", "lib-b", "lib-c", "lib-d"] {
        let library = sup.join("libs").join(name);
        std::fs::create_dir_all(&library).unwrap();
        run(&library, &["init", "--quiet", "--initial-branch=main"]);
        sandbox.write(&library, "src/one.txt", &format!("{name} one\n"));
        sandbox.write(&library, "src/two.txt", &format!("{name} two\n"));
        sandbox.commit(&library, &format!("Import {name}"));
        gitmodules.push_str(&format!("[submodule \"libs/{name}\"]\n\tpath = libs/{name}\n\turl = ../{name}.git\n"));
    }
    sandbox.write(&sup, ".gitmodules", &gitmodules);
    sandbox.commit(&sup, "Add the libraries");
    // lib-d is not initialized: its folder is empty, as after `git submodule deinit`.
    common::try_delete(&sup.join("libs").join("lib-d"));
    std::fs::create_dir_all(sup.join("libs").join("lib-d")).unwrap();
    sup
}

fn command_core() -> Git {
    let git = common::git();
    let mut options = git.read_options();
    options.status = sgd_core::ReadRoute::Command;
    git.set_read_options(options);
    // The configuration Git reads must be known first (C#: `CoreAsync` calls `ConfirmLocationsAsync`).
    git.locations().confirmed();
    git
}

/// What the comparison of two statuses looks at: path, both codes and whether it is a submodule.
fn changes_of(status: &sgd_core::RepositoryStatus) -> Vec<(String, char, char, bool)> {
    let mut changes: Vec<_> = status
        .changes
        .iter()
        .map(|change| (change.path.clone(), change.index_code, change.worktree_code, change.is_submodule))
        .collect();
    changes.sort();
    changes
}

/// The paths of Git's porcelain v2 status, as `(path, submodule state)` for the ordinary entries.
fn porcelain(directory: &Path, args: &[&str]) -> Vec<(String, String)> {
    let mut all = vec!["status", "--porcelain=v2", "--untracked-files=all", "-z"];
    all.extend(args);
    let mut entries: Vec<(String, String)> = run(directory, &all)
        .split('\0')
        .filter(|record| record.starts_with("1 "))
        .map(|record| {
            let fields: Vec<&str> = record.splitn(9, ' ').collect();
            (fields[8].to_string(), fields[2].to_string())
        })
        .collect();
    entries.sort();
    entries
}

fn open(git: &Git, path: &Path) -> RepositoryLocation {
    git.open(path).unwrap()
}

#[test]
fn dirt_inside_a_submodule_is_read_separately_and_together_matches_git() {
    let sandbox = Sandbox::new("dirt_inside_a_submodule_is_read_separately_and_together_matches_git");
    let sup = superproject(&sandbox);
    sandbox.write(&sup, "libs/lib-a/src/one.txt", "edited inside\n"); // modified content
    sandbox.write(&sup, "libs/lib-b/untracked.txt", "new inside\n"); // untracked content
    sandbox.write(&sup, "libs/lib-c/extra.txt", "committed inside\n"); // the recorded commit moves
    sandbox.commit(&sup.join("libs").join("lib-c"), "Move lib-c");
    sandbox.write(&sup, "README.md", "super edited\n");

    let git = command_core();
    let location = open(&git, &sup);
    let cancel = Cancel::new();
    let recursive_status = git.status_recursive(&location).unwrap();
    let workspace_status = git.status_command(&location).unwrap();
    assert!(recursive_status.submodule_content);
    assert!(!workspace_status.submodule_content);
    for name in ["libs/lib-a", "libs/lib-b"] {
        assert!(
            recursive_status
                .changes
                .iter()
                .any(|change| change.path == name && change.is_submodule && change.worktree_code == 'M'),
            "{name}"
        );
    }
    let mut workspace_paths: Vec<&str> = workspace_status.changes.iter().map(|change| change.path.as_str()).collect();
    workspace_paths.sort();
    assert_eq!(
        workspace_paths,
        ["README.md", "libs/lib-c"],
        "without the content: the superproject's file and the submodule whose commit moved"
    );
    assert!(
        workspace_status
            .changes
            .iter()
            .any(|change| change.path == "libs/lib-c" && change.is_submodule && change.worktree_code == 'M')
    );
    let recursive = porcelain(&sup, &[]);
    let workspace = porcelain(&sup, &["--ignore-submodules=dirty"]);
    // Without the content: only the submodule whose commit moved, and the superproject's own file.
    assert_eq!(workspace.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(), ["README.md", "libs/lib-c"]);
    // The moved commit is the submodule state Git calls "C" (commit changed).
    assert!(workspace.iter().any(|(path, sub)| path == "libs/lib-c" && sub.starts_with("SC")));

    let submodules = git.list_submodule_checkouts(&location).unwrap();
    assert_eq!(
        submodules.iter().map(|submodule| submodule.path.as_str()).collect::<Vec<_>>(),
        ["libs/lib-a", "libs/lib-b", "libs/lib-c"]
    );
    let mut inside = Vec::new();
    for submodule in &submodules {
        if git.has_changes_inside(submodule, &cancel).unwrap() {
            inside.push(submodule.path.clone());
        }
    }
    assert_eq!(inside, ["libs/lib-a", "libs/lib-b"]);

    // The recursive answer is the workspace answer plus the submodules with changes inside.
    let recursive_paths: Vec<&str> = recursive.iter().map(|(path, _)| path.as_str()).collect();
    let mut expected: Vec<String> = workspace.iter().map(|(path, _)| path.clone()).chain(inside).collect();
    expected.sort();
    assert_eq!(recursive_paths, expected);

    // The same through the library's reads: the recursive status is the workspace status plus the submodules with
    // changes inside (C#: the `expected` and `actual` of the test).
    let mut actual = changes_of(&workspace_status);
    actual.extend(["libs/lib-a", "libs/lib-b"].map(|path| (path.to_string(), '.', 'M', true)));
    actual.sort();
    assert_eq!(changes_of(&recursive_status), actual);
}

#[test]
fn a_clean_submodule_has_no_changes_inside_and_its_stamp_follows_commits_not_edits() {
    let sandbox = Sandbox::new("a_clean_submodule_has_no_changes_inside_and_its_stamp_follows_commits_not_edits");
    let sup = superproject(&sandbox);
    let git = command_core();
    let location = open(&git, &sup);
    let cancel = Cancel::new();
    let find = || {
        git.list_submodule_checkouts(&location)
            .unwrap()
            .into_iter()
            .find(|submodule| submodule.path == "libs/lib-a")
            .unwrap()
    };
    let before = find();
    assert!(!git.has_changes_inside(&before, &cancel).unwrap());

    sandbox.write(&sup, "libs/lib-a/src/one.txt", "edited\n");
    let edited = find();
    assert_eq!(before.stamp, edited.stamp); // working files are the watcher's business
    assert!(git.has_changes_inside(&edited, &cancel).unwrap());

    sandbox.commit(&sup.join("libs").join("lib-a"), "Commit inside");
    let committed = find();
    assert_ne!(before.stamp, committed.stamp);
    assert!(!git.has_changes_inside(&committed, &cancel).unwrap());
}

fn an_ignore_rule_reads_gits_own_answer(where_: &str) {
    let sandbox = Sandbox::new(&format!("an_ignore_rule_reads_gits_own_answer_{}", where_.trim_start_matches('.')));
    let sup = superproject(&sandbox);
    let git = command_core();
    let location = open(&git, &sup);
    // The configuration Git reads must be known first (C#: `ConfirmLocationsAsync`).
    git.locations().confirmed();
    assert!(git.can_leave_submodule_content(&location));

    if where_ == ".gitmodules" {
        run(&sup, &["config", "--file", ".gitmodules", "submodule.libs/lib-a.ignore", "all"]);
    } else {
        run(&sup, &["config", "diff.ignoreSubmodules", "untracked"]);
    }
    sandbox.write(&sup, "libs/lib-a/src/one.txt", "edited inside\n");
    sandbox.write(&sup, "libs/lib-b/untracked.txt", "new inside\n");

    // With a rule `--ignore-submodules=dirty` would override it: the workspace status reads Git's own answer.
    assert!(!git.can_leave_submodule_content(&location));
    let workspace = git.status_command(&location).unwrap();
    let recursive = git.status_recursive(&location).unwrap();
    assert!(workspace.submodule_content);
    assert_eq!(workspace.changes, recursive.changes);
    let arguments = sgd_core::status_arguments(!git.can_leave_submodule_content(&location));
    assert!(!arguments.contains(&"--ignore-submodules=dirty"));
}

#[test]
fn an_ignore_rule_in_gitmodules_reads_gits_own_answer() {
    an_ignore_rule_reads_gits_own_answer(".gitmodules");
}

#[test]
fn an_ignore_rule_in_the_configuration_reads_gits_own_answer() {
    an_ignore_rule_reads_gits_own_answer("config");
}

#[test]
fn without_a_rule_the_status_leaves_the_content_out() {
    let sandbox = Sandbox::new("without_a_rule_the_status_leaves_the_content_out");
    let sup = superproject(&sandbox);
    let git = command_core();
    let location = open(&git, &sup);
    git.locations().confirmed();
    assert!(git.can_leave_submodule_content(&location));
    assert!(sgd_core::status_arguments(true).iter().all(|argument| *argument != "--ignore-submodules=dirty"));
    assert!(sgd_core::status_arguments(false).contains(&"--ignore-submodules=dirty"));
    // A bare repository has no submodule content to leave out.
    let bare = sandbox.path(&["bare.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", bare.to_str().unwrap()]);
    assert!(git.can_leave_submodule_content(&open(&git, &bare)));
}

fn a_private_global_configuration_is_the_one_checked_for_ignore_rules(ignore_rule: bool) {
    let sandbox =
        Sandbox::new(&format!("a_private_global_configuration_is_the_one_checked_for_ignore_rules_{ignore_rule}"));
    let sup = superproject(&sandbox);
    sandbox.write(
        &sup,
        "libs/lib-a/src/one.txt",
        "edited inside
",
    );
    let global = sandbox.write(
        &sandbox.root,
        "private.gitconfig",
        &format!(
            "[user]
	name = Core Tests
	email = core-tests@example.invalid
{}",
            if ignore_rule {
                "[diff]
	ignoreSubmodules = all
"
            } else {
                ""
            }
        ),
    );
    // As the self-checks run: a private global file, no system file. Git's own location report then names no system
    // file, so the variables alone must say which files Git reads.
    let git = Git::with_environment(
        common::git_executable(),
        vec![
            ("GIT_CONFIG_GLOBAL".to_string(), global.to_string_lossy().into_owned()),
            ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
        ],
    );
    let mut options = git.read_options();
    options.status = sgd_core::ReadRoute::Command;
    git.set_read_options(options);
    git.locations().confirmed();
    let location = open(&git, &sup);
    assert_eq!(!git.can_leave_submodule_content(&location), ignore_rule);
    let workspace = git.status_command(&location).unwrap();
    assert_eq!(workspace.submodule_content, ignore_rule);
    assert_eq!(
        git.status_recursive(&location).unwrap().changes.iter().any(|change| change.path == "libs/lib-a"),
        !ignore_rule
    );
    // Git's recursive status agrees: with the rule the submodule's edit is not reported.
    let recursive = run_with_global(&sup, &global, &["status", "--porcelain=v2", "--untracked-files=all", "-z"]);
    assert_eq!(recursive.contains("libs/lib-a"), !ignore_rule);
}

fn run_with_global(directory: &Path, global: &Path, args: &[&str]) -> String {
    common::run_with(&[("GIT_CONFIG_GLOBAL", global.to_str().unwrap()), ("GIT_CONFIG_NOSYSTEM", "1")], directory, args)
}

#[test]
fn a_private_global_configuration_without_a_rule_leaves_the_content_out() {
    a_private_global_configuration_is_the_one_checked_for_ignore_rules(false);
}

#[test]
fn a_private_global_configuration_with_a_rule_reads_gits_own_answer() {
    a_private_global_configuration_is_the_one_checked_for_ignore_rules(true);
}

#[test]
fn a_checkout_without_submodules_lists_none() {
    let sandbox = Sandbox::new("a_checkout_without_submodules_lists_none");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "Initial commit");
    let git = command_core();
    let location = open(&git, &repo);
    assert!(git.list_submodule_checkouts(&location).unwrap().is_empty());
    assert!(git.list_submodules(&location).unwrap().is_empty());
    assert!(!git.status_command(&location).unwrap().submodule_content);
    assert!(git.status_recursive(&location).unwrap().submodule_content);
    // A bare repository has no content to leave out: the default answer.
    let bare = sandbox.path(&["bare.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", bare.to_str().unwrap()]);
    assert!(git.status_command(&open(&git, &bare)).unwrap().submodule_content);
}

/// The in-process read of a command Git's instance reports what the command route reports for the same checkout.
#[test]
fn the_in_process_status_reports_what_the_command_route_reports() {
    let sandbox = Sandbox::new("the_in_process_status_reports_what_the_command_route_reports");
    let repo = sandbox.init("repo");
    sandbox.write(
        &repo, "a.txt", "a
",
    );
    sandbox.commit(&repo, "Initial commit");
    sandbox.write(
        &repo, "a.txt", "edited
",
    );
    // The edit was made in the second the index was written: such a "racy" file makes the in-process read give way to the
    // command route when the machine is slow. An index stamped later than the file makes the first read a plain one.
    let index = std::fs::File::options().write(true).open(repo.join(".git").join("index")).unwrap();
    index.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30)).unwrap();
    drop(index);
    let git = common::git();
    let mut options = git.read_options();
    options.status = sgd_core::ReadRoute::Native;
    git.set_read_options(options);
    git.locations().confirmed();
    let location = open(&git, &repo);
    let read = git.status(&location).unwrap();
    assert_eq!(git.last_route("status"), Some("native"), "the in-process read answered");
    assert_eq!(read.submodule_content, git.status_command(&location).unwrap().submodule_content);
    assert!(!read.submodule_content);
}

/// The status record's `<sub>` field and object IDs become `changed_inside`, `commit_moved`, `head_object` and
/// `index_object`, as Git's recursive status reports them, and `can_stage` follows. Port of the `ChangedInside`
/// assertions of `SubmoduleStatusTests.cs`.
#[test]
fn the_status_record_says_what_is_inside_and_what_moved() {
    let sandbox = Sandbox::new("the_status_record_says_what_is_inside_and_what_moved");
    let sup = superproject(&sandbox);
    sandbox.write(&sup, "libs/lib-a/src/one.txt", "edited inside\n");
    sandbox.write(&sup, "libs/lib-b/untracked.txt", "new inside\n");
    sandbox.write(&sup, "libs/lib-c/extra.txt", "committed inside\n");
    sandbox.commit(&sup.join("libs").join("lib-c"), "Move lib-c");
    sandbox.write(&sup, "README.md", "super edited\n");

    let git = command_core();
    let location = open(&git, &sup);
    let recursive = git.status_recursive(&location).unwrap();
    let row = |name: &str| recursive.changes.iter().find(|change| change.path == name).unwrap();
    let (a, b, c, readme) = (row("libs/lib-a"), row("libs/lib-b"), row("libs/lib-c"), row("README.md"));
    assert!(a.changed_inside && !a.commit_moved && !a.can_stage());
    assert!(b.changed_inside && !b.commit_moved && !b.can_stage());
    assert!(!c.changed_inside && c.commit_moved && c.can_stage());
    assert!(!readme.changed_inside && !readme.commit_moved && readme.head_object.is_none() && readme.can_stage());
    // The commit the index records, and the one HEAD records (the same: nothing is staged).
    let recorded = run(&sup, &["rev-parse", ":libs/lib-c"]).trim().to_string();
    assert_eq!(c.index_object.as_deref(), Some(recorded.as_str()));
    assert_eq!(c.head_object.as_deref(), Some(recorded.as_str()));

    // Without the content, only what moved is listed, and it is not "changed inside".
    let workspace = git.status_command(&location).unwrap();
    let moved = workspace.changes.iter().find(|change| change.path == "libs/lib-c").unwrap();
    assert!(!moved.changed_inside && moved.commit_moved);
    assert!(workspace.changes.iter().all(|change| change.path != "libs/lib-a"));

    // A staged new commit: the index and HEAD differ.
    run(&sup, &["add", "libs/lib-c"]);
    let staged = git.status_command(&location).unwrap();
    let staged_row = staged.changes.iter().find(|change| change.path == "libs/lib-c").unwrap();
    assert_eq!(staged_row.index_code, 'M');
    assert_ne!(staged_row.head_object, staged_row.index_object);
    assert_eq!(staged_row.head_object.as_deref(), Some(recorded.as_str()));
    assert_eq!(
        staged_row.index_object.as_deref(),
        Some(run(&sup.join("libs").join("lib-c"), &["rev-parse", "HEAD"]).trim())
    );
}

/// G2 recheck N4: a file inside a submodule that the built-in status cannot read (here: one a configured filter would
/// convert, which only Git runs) counts as a change inside, because the number decides whether removing the submodule
/// loses work.
#[test]
fn a_file_inside_a_submodule_that_cannot_be_read_counts_as_a_change() {
    let sandbox = Sandbox::new("n4_unread_inside");
    let sup = superproject(&sandbox);
    let library = sup.join("libs").join("lib-a");
    run(&library, &["config", "filter.up.clean", "cat"]);
    sandbox.write(&library, ".gitattributes", "*.txt filter=up\n");
    sandbox.commit(&library, "Filter the text files");
    // The files were written in the second the index was: Git reads such "racy" files again, through the filter. An
    // index stamped later than they are makes the first read below a plain one.
    let index = std::fs::File::options().write(true).open(library.join(".git").join("index")).unwrap();
    index.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30)).unwrap();
    drop(index);
    let git = {
        common::git_executable(); // the shared test environment is in place first
        common::native(Vec::new())
    };
    let location = open(&git, &sup);
    let cancel = Cancel::new();
    let find = || {
        git.list_submodule_checkouts(&location)
            .unwrap()
            .into_iter()
            .find(|submodule| submodule.path == "libs/lib-a")
            .unwrap()
    };
    assert!(!git.has_changes_inside(&find(), &cancel).unwrap(), "clean to begin with");
    // The same size as it was (10 bytes), so that Git has to read the file through the filter.
    sandbox.write(&sup, "libs/lib-a/src/one.txt", "LIB-A ONE\n");
    let submodule = find();
    assert!(git.has_changes_inside(&submodule, &cancel).unwrap(), "an unreadable file is not a clean one");
    assert_eq!(git.count_changes_inside(&submodule, 100, &cancel).unwrap(), 1);
    assert!(git.cli_attempts().is_empty(), "{:?}", git.cli_attempts());
}
