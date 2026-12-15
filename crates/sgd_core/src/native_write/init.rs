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
    let made_folder = !path.exists();
    let created = (|| -> Result<()> {
        std::fs::create_dir_all(&path)
            .map_err(|e| git_error(format!("fatal: cannot mkdir {}: {e}", path.display()), 128))?;
        if existing {
            return Ok(());
        }
        let mut options = RepositoryInitOptions::new();
        options.initial_head(initial_branch).no_reinit(false).mkdir(false).mkpath(false);
        Repository::init_opts(&path, &options).map(drop).map_err(|e| super::fatal(&e))
    })();
    if let Err(error) = created {
        if !existing {
            // Only what this call may have made, and only when it is exactly that.
            let git_folder = path.join(".git");
            if git_folder.is_dir() {
                let _ = std::fs::remove_dir_all(&git_folder);
            }
            if made_folder {
                let _ = std::fs::remove_dir(&path);
            }
        }
        return Err(error);
    }
    git.open(&path)
}
