//! A repository reached through a link (a junction on Windows, a symbolic link elsewhere): the branches, worktrees and
//! remotes and the branch tips are read by the built-in engine, with the paths Git prints (the real ones), and equal Git's.

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, ReadOptions, ReadRoute};
use std::path::Path;

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

fn oracle() -> Git {
    let git = common::git();
    git.set_read_options(ReadOptions { inventory: ReadRoute::Command, ..ReadOptions::default() });
    git
}

fn link(target: &Path, at: &Path) {
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(at)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .expect("mklink");
        assert!(status.success(), "mklink /J failed");
    }
    #[cfg(not(windows))]
    std::os::unix::fs::symlink(target, at).expect("symlink");
}

fn unlink(at: &Path) {
    let _ = std::fs::remove_dir(at).or_else(|_| std::fs::remove_file(at));
}

fn text(git: &Git, checkout: &Path) -> Vec<String> {
    let location = git.open(checkout).unwrap_or_else(|e| panic!("open: {e:#}"));
    let inventory = git.read_inventory(&location, None).unwrap_or_else(|e| panic!("inventory: {e:#}"));
    let tips = git.list_branch_tips(&location).unwrap_or_else(|e| panic!("tips: {e:#}"));
    vec![
        format!("{:?}", inventory.branches),
        format!("{:?}", inventory.worktrees),
        format!("{:?}", inventory.remotes),
        format!("{tips:?}"),
    ]
}

#[test]
fn a_repository_behind_a_link_is_read_with_real_paths_like_git() {
    let sandbox = Sandbox::new("link_path");
    let real = sandbox.init("real");
    std::fs::write(real.join("f.txt"), "one\n").unwrap();
    run(&real, &["add", "."]);
    run(&real, &["commit", "-q", "-m", "first"]);
    run(&real, &["branch", "side"]);
    let other = sandbox.path(&["other"]);
    run(&real, &["worktree", "add", "-q", &other.to_string_lossy(), "side"]);
    let alias = sandbox.path(&["alias"]);
    link(&real, &alias);
    let through_git = text(&oracle(), &alias);
    let through_native = text(&native(), &alias);
    unlink(&alias);
    assert_eq!(through_native, through_git);
}
