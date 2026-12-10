//! The workspace status leaves the submodules' content out (no status inside each submodule) and
//! `has_changes_inside` reads it per submodule. Together they must give Git's recursive answer. Port of
//! `SubmoduleStatusTests.cs`.
//!
//! Left out here, because `sgd_core` has no workspace status with `SubmoduleContent`, `ChangedInside`, `CommitMoved`
//! or `CanStage` yet: the parts of the C# tests that assert those fields. The same comparison is made below on Git's
//! own porcelain output.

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
    git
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
}
