//! A repository reached through a link (a junction on Windows, a symbolic link elsewhere): the branches, worktrees and
//! remotes and the branch tips are read by the built-in engine, with the paths Git prints (the real ones), and equal Git's.

mod common;

use common::{Sandbox, run};
use sgd_core::Git;
use std::path::Path;

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

/// What [`text`] gives, read by Git alone.
fn text_of_git(checkout: &Path) -> Vec<String> {
    let tips = common::oracle::branch_tips(checkout);
    assert!(tips.len() > 1, "Git lists the branches: {tips:?}");
    vec![
        format!("{:?}", common::oracle::branches(checkout)),
        format!("{:?}", common::oracle::worktrees(checkout)),
        format!("{:?}", common::oracle::remote_names(checkout)),
        format!("{tips:?}"),
    ]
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
    let through_git = text_of_git(&alias);
    let through_native = text(&native(), &alias);
    unlink(&alias);
    assert_eq!(through_native, through_git);
}

#[cfg(windows)]
fn fixture(sandbox: &Sandbox, name: &str) -> std::path::PathBuf {
    let real = sandbox.init(name);
    std::fs::write(real.join("f.txt"), "one\n").unwrap();
    run(&real, &["add", "."]);
    run(&real, &["commit", "-q", "-m", "first"]);
    run(&real, &["branch", "side"]);
    real
}

/// A path written in other capitals than the folder has on disk (Windows folds them): the paths come out as Git prints them,
/// with no case "corrected" and no link resolved where there is none.
#[cfg(windows)]
#[test]
fn a_path_in_other_capitals_is_read_like_git() {
    let sandbox = Sandbox::new("link_path_case");
    let real = fixture(&sandbox, "MixedCaseRepo");
    let swapped = std::path::PathBuf::from(real.to_string_lossy().to_uppercase());
    let lowered = std::path::PathBuf::from(real.to_string_lossy().to_lowercase());
    for path in [swapped, lowered] {
        assert_eq!(text(&native(), &path), text_of_git(&path), "{}", path.display());
    }
}

/// The same repository through `\\localhost\C$\...`: no link, a UNC path. Skipped (said so) when the administrative share is not
/// reachable without elevation.
#[cfg(windows)]
#[test]
fn a_repository_on_a_unc_path_is_read_like_git() {
    let sandbox = Sandbox::new("link_path_unc");
    let real = fixture(&sandbox, "repo");
    let text_path = real.to_string_lossy().to_string();
    let Some((drive, rest)) = text_path.split_once(":\\") else { return };
    let unc = std::path::PathBuf::from(format!(r"\\localhost\{}$\{rest}", drive.to_uppercase()));
    if std::fs::metadata(&unc).is_err() {
        println!("skipped: {} is not reachable without elevation", unc.display());
        return;
    }
    // Git itself may refuse a repository on a share it does not own ("dubious ownership"): nothing to compare then
    if common::oracle::location(&unc, &[]).is_none() {
        println!("skipped: Git refuses {}", unc.display());
        return;
    }
    assert_eq!(text(&native(), &unc), text_of_git(&unc));
}
