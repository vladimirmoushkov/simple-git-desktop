//! The in-process inventory must equal the three Git commands; the stamp must notice every change.
//! Port of `InventoryTests.cs`.

mod common;

use common::{Sandbox, run};
use sgd_core::{BranchReference, Git, RepositoryChanges, RepositoryLocation, Worktree};
use std::sync::Arc;

fn describe(branches: &[BranchReference], worktrees: &[Worktree], remotes: &[String]) -> String {
    let branches: Vec<String> = branches.iter().map(|b| format!("{b:?}")).collect();
    let worktrees: Vec<String> = worktrees.iter().map(|w| format!("{w:?}")).collect();
    format!("{}\n--\n{}\n--\n{}", branches.join("\n"), worktrees.join("\n"), remotes.join("\n"))
}

/// The remote names as `git remote` prints them.
fn remote_names(location: &RepositoryLocation) -> Vec<String> {
    run(location.command_directory(), &["remote"]).lines().map(str::to_string).collect()
}

fn assert_inventory(git: &Git, location: &RepositoryLocation, expect_native: bool) {
    let branches = git.branches(location).unwrap();
    let worktrees = git.worktrees(location).unwrap();
    let remotes = remote_names(location);
    let expected = describe(&branches, &worktrees, &remotes);
    let native = git.try_read_inventory(location, &git.read_repository_stamp(location));
    // The in-process route runs where the library knows Git's file locations (Git for Windows' layout); elsewhere
    // it declines and the commands answer (C#: `expectNative` is true on every platform, which reads the locations
    // from `git var -l`: that part is not ported yet, see locations.rs).
    if expect_native && cfg!(windows) {
        assert!(native.is_some(), "the in-process inventory was declined");
    }
    if let Some(native) = native {
        assert_eq!(expected, describe(&native.branches, &native.worktrees, &native.remotes));
    }
    let inventory = git.read_inventory(location, None).unwrap();
    assert_eq!(expected, describe(&inventory.branches, &inventory.worktrees, &inventory.remotes));
}

#[test]
fn branches_worktrees_and_remotes_match_git() {
    let sandbox = Sandbox::new("branches_worktrees_and_remotes_match_git");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "initial");
    for name in ["zeta", "Alpha", "feature/one", "feature/two/deep", "ünïcødé", "a-b", "a.b", "a_b"] {
        run(&repo, &["branch", name]);
    }
    run(&repo, &["pack-refs", "--all"]);
    run(&repo, &["branch", "loose-after-pack"]);
    run(&repo, &["remote", "add", "zeta", "https://example.invalid/z.git"]);
    run(&repo, &["remote", "add", "alpha", "https://example.invalid/a.git"]);
    run(&repo, &["config", "remote.Mid.fetch", "+refs/heads/*:refs/remotes/Mid/*"]);
    run(&repo, &["config", "remote.pushDefault", "zeta"]);
    run(&repo, &["update-ref", "refs/remotes/alpha/main", "HEAD"]);

    let path = |name: &str| sandbox.path(&[name]).to_string_lossy().into_owned();
    run(&repo, &["worktree", "add", "--quiet", &path("wt b"), "zeta"]);
    run(&repo, &["worktree", "add", "--quiet", &path("Wt-a"), "feature/one"]);
    run(&repo, &["worktree", "add", "--quiet", "--detach", &path("wt-detached"), "HEAD"]);
    run(&repo, &["worktree", "add", "--quiet", &path("wt-locked"), "a-b"]);
    run(&repo, &["worktree", "lock", "--reason", "on a removable drive", &path("wt-locked")]);
    run(&repo, &["worktree", "add", "--quiet", &path("wt-locked-plain"), "a.b"]);
    run(&repo, &["worktree", "lock", &path("wt-locked-plain")]);
    run(&repo, &["worktree", "add", "--quiet", &path("wt-gone"), "a_b"]);
    common::try_delete(&sandbox.path(&["wt-gone"]));
    run(&repo, &["worktree", "add", "--quiet", "-b", "unborn-later", &path("wt-new-branch")]);

    let git = common::git();
    let location = git.open(&repo).unwrap();
    assert_inventory(&git, &location, true);
    assert_inventory(&git, &git.open(&sandbox.path(&["wt b"])).unwrap(), true);
}

#[test]
fn a_bare_repository_with_worktrees_matches_git() {
    let sandbox = Sandbox::new("a_bare_repository_with_worktrees_matches_git");
    let source = sandbox.init("source");
    sandbox.write(&source, "a.txt", "a\n");
    sandbox.commit(&source, "initial");
    run(&source, &["branch", "other"]);
    let bare = sandbox.path(&["bare.git"]);
    run(&sandbox.root, &["clone", "--quiet", "--bare", &source.to_string_lossy(), &bare.to_string_lossy()]);
    run(&bare, &["worktree", "add", "--quiet", &sandbox.path(&["checkout"]).to_string_lossy(), "other"]);
    let git = common::git();
    assert_inventory(&git, &git.open(&bare).unwrap(), true);
    assert_inventory(&git, &git.open(&sandbox.path(&["checkout"])).unwrap(), true);
}

#[test]
fn stamp_notices_each_kind_of_change_and_inventory_is_reused_otherwise() {
    let sandbox = Sandbox::new("stamp_notices_each_kind_of_change_and_inventory_is_reused_otherwise");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "initial");
    let git = common::git();
    let location = git.open(&repo).unwrap();
    let first = git.read_inventory(&location, None).unwrap();

    let step = |change: &dyn Fn()| -> RepositoryChanges {
        let before = git.read_repository_stamp(&location);
        change();
        git.read_repository_stamp(&location).compare_to(Some(&before))
    };

    assert_eq!(step(&|| {}), RepositoryChanges::NONE);
    assert_eq!(step(&|| drop(sandbox.write(&repo, "a.txt", "edited\n"))), RepositoryChanges::NONE);
    // How much of the history is here is told apart, too, though it is none of these changes.
    let before = git.read_repository_stamp(&location);
    let tip = run(&repo, &["rev-parse", "HEAD"]);
    std::fs::write(repo.join(".git").join("shallow"), tip).unwrap();
    let cut = git.read_repository_stamp(&location);
    assert!(cut != before && cut.shallow != before.shallow && cut.compare_to(Some(&before)) == RepositoryChanges::NONE);
    std::fs::remove_file(repo.join(".git").join("shallow")).unwrap();
    assert_eq!(git.read_repository_stamp(&location), before);
    assert!(step(&|| drop(run(&repo, &["add", "a.txt"]))).has(RepositoryChanges::INDEX));
    let commit = step(&|| drop(run(&repo, &["commit", "--quiet", "-m", "c"])));
    assert!(commit.has(RepositoryChanges::REFERENCES) && commit.has(RepositoryChanges::INDEX));
    assert!(step(&|| drop(run(&repo, &["branch", "new"]))).has(RepositoryChanges::REFERENCES));
    assert!(step(&|| drop(run(&repo, &["pack-refs", "--all"]))).has(RepositoryChanges::REFERENCES));
    assert!(
        step(&|| drop(run(&repo, &["remote", "add", "origin", "https://example.invalid/o.git"])))
            .has(RepositoryChanges::CONFIGURATION)
    );
    let linked = sandbox.path(&["linked"]);
    let linked_text = linked.to_string_lossy().into_owned();
    assert!(
        step(&|| drop(run(&repo, &["worktree", "add", "--quiet", &linked_text, "new"])))
            .has(RepositoryChanges::WORKTREES)
    );
    assert!(step(&|| drop(run(&repo, &["worktree", "lock", &linked_text]))).has(RepositoryChanges::WORKTREES));
    assert!(step(&|| drop(run(&repo, &["checkout", "--quiet", "--detach"]))).has(RepositoryChanges::HEAD));
    assert!(
        step(&|| std::fs::write(repo.join(".git").join("FETCH_HEAD"), "x\n").unwrap())
            .has(RepositoryChanges::FETCH_HEAD)
    );
    let linked_head = step(&|| drop(run(&linked, &["commit", "--quiet", "--allow-empty", "-m", "in linked"])));
    assert!(linked_head.has(RepositoryChanges::REFERENCES));

    let current = git.read_inventory(&location, None).unwrap();
    assert!(!Arc::ptr_eq(&first.branches, &current.branches));
    let again = git.read_inventory(&location, Some(&current)).unwrap();
    assert_eq!(current.branches, again.branches);
    assert!(Arc::ptr_eq(&current.branches, &again.branches)); // reused without reading
    run(&repo, &["branch", "one-more"]);
    let reread = git.read_inventory(&location, Some(&again)).unwrap();
    assert!(reread.branches.iter().any(|branch| branch.name == "one-more"));
}

/// L20: a submodule with a sparse checkout has `extensions.worktreeConfig` on, and Git moves its `core.worktree` into the
/// main working folder's `config.worktree`. A linked worktree of that submodule has no `core.worktree` at all (Git
/// answers there), but the common handle's merged configuration shows the main folder's entry: the guard compared it
/// with the linked folder and declined. The guard reads the setting the way Git's setup does for the checkout asked about.
#[test]
fn a_linked_worktree_of_a_sparse_submodule_has_its_inventory_read_in_process() {
    let sandbox = Sandbox::new("l20_sparse_submodule");
    let upstream = sandbox.init("upstream");
    sandbox.write(&upstream, "lib.txt", "one\n");
    sandbox.write(&upstream, "src/deep/a.txt", "deep\n");
    sandbox.commit(&upstream, "Start the library");
    let root = sandbox.init("super");
    sandbox.write(&root, "README.md", "# Super\n");
    sandbox.commit(&root, "Start the superproject");
    run(
        &root,
        &["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", upstream.to_str().unwrap(), "libs/lib"],
    );
    run(&root, &["commit", "--quiet", "-m", "Add the submodule"]);
    let module = root.join("libs").join("lib");
    run(&module, &["sparse-checkout", "init", "--cone"]);
    let linked = sandbox.path(&["lib-linked"]);
    run(&module, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().unwrap()]);
    // (the setup this test is about: the extension is on and the shared configuration has no core.worktree any more)
    let git_directory = {
        let line = std::fs::read_to_string(module.join(".git")).unwrap();
        module.join(line.trim().trim_start_matches("gitdir:").trim())
    };
    let shared = std::fs::read_to_string(git_directory.join("config")).unwrap().to_lowercase();
    assert!(shared.contains("worktreeconfig = true"), "{shared}");
    assert!(!shared.contains("worktree = "), "Git moved core.worktree out of the shared file: {shared}");

    let git = common::git();
    assert_inventory(&git, &git.open(&module).unwrap(), true);
    assert_inventory(&git, &git.open(&linked).unwrap(), true);
}
