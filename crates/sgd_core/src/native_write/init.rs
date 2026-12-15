//! `git init --initial-branch=main -- <path>`: a new repository in `path`, then its location.
//!
//! libgit2 lays out the repository (HEAD, config with `core.*` probed for this file system, the object and ref
//! folders, `description`, `info/exclude`) from its own built-in template unless a template folder is configured
//! (`init.templateDir`, which libgit2 reads from the global configuration). Git's sample hooks are not created. A path
//! that is already a repository is opened as it is (Git's "Reinitialized"). A failure removes only what this call
//! created: the folder when it did not exist and is empty, `.git` when it did not exist before; nothing else is ever
//! deleted.

use crate::Git;
use crate::model::RepositoryLocation;
use crate::process::{full_path, git_error, unsupported_error};
use anyhow::Result;
use git2::{Repository, RepositoryInitOptions};
use std::path::Path;

/// Creates (or reopens) the repository at `directory` with `initial_branch` as its first branch.
pub fn init(git: &Git, directory: &Path, initial_branch: &str) -> Result<RepositoryLocation> {
    init_with(git, directory, initial_branch, &mut |_| Ok(()))
}

/// The folders of `path` (the deepest first) that do not exist yet, so a failure removes exactly those and no more.
fn missing_folders(path: &Path) -> Vec<std::path::PathBuf> {
    let mut missing = Vec::new();
    let mut at = Some(path);
    while let Some(folder) = at {
        if folder.exists() || folder.as_os_str().is_empty() {
            break;
        }
        missing.push(folder.to_path_buf());
        at = folder.parent();
    }
    missing
}

/// `init`, with `after_create` run once the repository exists and before it is opened: a step that can fail, so the
/// cleanup of everything the call made is exercised by a test (any error after the creation takes the same road).
fn init_with(
    git: &Git,
    directory: &Path,
    initial_branch: &str,
    after_create: &mut dyn FnMut(&Path) -> Result<()>,
) -> Result<RepositoryLocation> {
    let path = full_path(directory);
    if let Err(reason) = git.config_context().activate() {
        return Err(unsupported_error("create a repository", reason.reason().to_string()));
    }
    if initial_branch.starts_with('-') || !git2::Branch::name_is_valid(initial_branch).unwrap_or(false) {
        return Err(git_error(format!("fatal: invalid initial branch name: '{initial_branch}'"), 128));
    }
    if path.is_file() {
        return Err(git_error(format!("fatal: cannot mkdir {}: File exists", path.display()), 128));
    }
    let existing = path.join(".git").exists();
    let made_folders = missing_folders(&path);
    let result = (|| -> Result<RepositoryLocation> {
        std::fs::create_dir_all(&path)
            .map_err(|e| git_error(format!("fatal: cannot mkdir {}: {e}", path.display()), 128))?;
        if !existing {
            let mut options = RepositoryInitOptions::new();
            options.initial_head(initial_branch).no_reinit(false).mkdir(false).mkpath(false);
            Repository::init_opts(&path, &options).map(drop).map_err(|e| super::fatal(&e))?;
        }
        after_create(&path)?;
        git.open(&path)
    })();
    if result.is_err() && !existing {
        // Only what this call made, and only while it is still empty (`remove_dir` refuses anything else).
        let git_folder = path.join(".git");
        if git_folder.is_dir() {
            let _ = std::fs::remove_dir_all(&git_folder);
        }
        for folder in &made_folders {
            if std::fs::remove_dir(folder).is_err() {
                break;
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An engine that reads no configuration of the machine's user.
    fn isolated(root: &Path) -> Git {
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let global = home.join("global.gitconfig");
        std::fs::write(&global, "").unwrap();
        let (home, global) = (home.display().to_string(), global.display().to_string());
        Git::native(vec![
            ("HOME".to_string(), home.clone()),
            ("USERPROFILE".to_string(), home.clone()),
            ("XDG_CONFIG_HOME".to_string(), format!("{home}/xdg")),
            ("GIT_CONFIG_GLOBAL".to_string(), global),
            ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
        ])
    }

    fn temporary(name: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("simplegit-init-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn a_failure_after_the_creation_removes_everything_the_call_made() {
        let root = temporary("fresh");
        let git = isolated(&root);
        let target = root.join("one").join("two");
        let error = init_with(&git, &target, "main", &mut |path| {
            assert!(path.join(".git").exists(), "the repository exists when the step runs");
            Err(git_error("fatal: injected failure", 128))
        })
        .expect_err("the step fails");
        assert!(error.to_string().contains("injected failure"));
        assert!(!root.join("one").exists(), "the folders the call made are gone");
        assert!(root.exists(), "a folder that was there before stays");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failure_keeps_a_folder_that_held_files_and_the_files() {
        let root = temporary("existing");
        let git = isolated(&root);
        std::fs::write(root.join("keep.txt"), "mine").unwrap();
        init_with(&git, &root, "main", &mut |_| Err(git_error("fatal: injected failure", 128))).expect_err("fails");
        assert_eq!(std::fs::read_to_string(root.join("keep.txt")).unwrap(), "mine");
        assert!(!root.join(".git").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
