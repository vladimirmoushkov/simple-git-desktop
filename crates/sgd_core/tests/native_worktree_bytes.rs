//! A worktree added or moved through a link into a folder whose name is not UTF-8. The engine writes the resolved
//! folder into `gitdir`, so it refuses such a folder by name before anything changes: written with replacement
//! characters, the file would name another folder, and `git worktree prune` would drop the registration with its index.
#![cfg(all(unix, not(target_os = "macos")))]

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::native(Vec::new())
}

struct Setup {
    repository: PathBuf,
    plain: PathBuf,
    /// The folder with the Latin-1 name, and the link to it.
    real: PathBuf,
    link: PathBuf,
}

/// A repository with a worktree `plain` that holds a staged file.
fn setup(sandbox: &Sandbox) -> Setup {
    let repository = sandbox.init("repository");
    sandbox.write(&repository, "a.txt", "a\n");
    sandbox.commit(&repository, "one");
    let plain = sandbox.path(&["plain"]);
    run(&repository, &["worktree", "add", "--quiet", "-b", "plain", plain.to_str().unwrap()]);
    sandbox.write(&plain, "staged.txt", "staged work\n");
    run(&plain, &["add", "staged.txt"]);
    let real = sandbox.path(&[]).join(OsStr::from_bytes(b"real-\xe9"));
    std::fs::create_dir(&real).unwrap();
    let link = sandbox.path(&["link"]);
    std::os::unix::fs::symlink(&real, &link).unwrap();
    Setup { repository, plain, real, link }
}

fn files(setup: &Setup) -> Vec<Vec<u8>> {
    let admin = setup.repository.join(".git/worktrees/plain");
    [admin.join("gitdir"), setup.plain.join(".git")].iter().map(|file| std::fs::read(file).unwrap()).collect()
}

/// The refusal left everything as it was, and Git's prune keeps the worktree with its staged file.
fn unchanged(setup: &Setup, before: &[Vec<u8>], result: anyhow::Result<()>) {
    let error = format!("{:#}", result.expect_err("a folder that cannot be written down is refused"));
    assert!(error.contains("not UTF-8") && error.contains("real-\\xE9"), "{error}");
    assert_eq!(files(setup), before, "{error}");
    assert_eq!(std::fs::read_dir(&setup.real).unwrap().count(), 0, "{error}");
    run(&setup.repository, &["worktree", "prune", "--expire", "now"]);
    assert_eq!(run(&setup.plain, &["status", "--porcelain"]), "A  staged.txt\n", "{error}");
}

fn move_to(setup: &Setup, destination: &Path) -> anyhow::Result<()> {
    let git = native();
    let location = git.open(&setup.repository).unwrap();
    let worktree = git
        .worktrees(&location)
        .unwrap()
        .into_iter()
        .find(|worktree| worktree.path.ends_with("plain"))
        .expect("the worktree is listed");
    git.move_worktree(&location, &worktree, destination)
}

#[test]
fn a_move_through_a_link_into_a_folder_that_is_not_utf_8_is_refused() {
    let sandbox = Sandbox::new("worktree_bytes_move");
    let setup = setup(&sandbox);
    let before = files(&setup);
    unchanged(&setup, &before, move_to(&setup, &setup.link.join("moved")));
}

#[test]
fn a_move_to_a_path_that_is_not_utf_8_is_refused() {
    let sandbox = Sandbox::new("worktree_bytes_direct");
    let setup = setup(&sandbox);
    let before = files(&setup);
    unchanged(&setup, &before, move_to(&setup, &setup.real.join("moved")));
}

#[test]
fn an_add_through_a_link_into_a_folder_that_is_not_utf_8_is_refused() {
    let sandbox = Sandbox::new("worktree_bytes_add");
    let setup = setup(&sandbox);
    let before = files(&setup);
    let git = native();
    let location = git.open(&setup.repository).unwrap();
    let branches = run(&setup.repository, &["for-each-ref"]);
    let result = git.add_worktree(&location, &setup.link.join("new"), "new", Some("main"), None, &Cancel::new());
    assert_eq!(run(&setup.repository, &["for-each-ref"]), branches, "a branch was left");
    assert!(!setup.repository.join(".git/worktrees/new").exists(), "a registration was left");
    unchanged(&setup, &before, result);
}

/// A submodule whose path is not UTF-8 is a submodule all the same: Git does not move a worktree that holds one.
#[test]
fn a_worktree_with_a_submodule_that_is_not_utf_8_is_not_moved() {
    let sandbox = Sandbox::new("worktree_bytes_submodule");
    let setup = setup(&sandbox);
    let module = setup.plain.join(OsStr::from_bytes(b"lib\xe9"));
    std::fs::create_dir(&module).unwrap();
    run(&module, &["init", "--quiet"]);
    let commit = run(&setup.repository, &["rev-parse", "HEAD"]);
    let entry = [b"160000,", commit.trim().as_bytes(), b",lib\xe9"].concat();
    let added = common::command()
        .current_dir(&setup.plain)
        .args(["update-index", "--add", "--cacheinfo"])
        .arg(OsStr::from_bytes(&entry))
        .status()
        .unwrap();
    assert!(added.success());
    let destination = sandbox.path(&["moved"]);
    let gits = common::command()
        .current_dir(&setup.repository)
        .args(["worktree", "move"])
        .args([&setup.plain, &destination])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&gits.stderr).into_owned();
    assert!(!gits.status.success() && said.contains("submodules"), "{said}");
    let before = files(&setup);
    let error = format!("{:#}", move_to(&setup, &destination).expect_err("Git refuses this"));
    assert!(error.contains(said.trim()), "{error}");
    assert_eq!(files(&setup), before, "{error}");
    assert!(!destination.exists() && module.is_dir(), "{error}");
}
