//! Opening a checkout or a bare repository without a Git program: what `git rev-parse --path-format=absolute
//! --git-common-dir --absolute-git-dir --is-bare-repository --is-inside-work-tree --show-toplevel` answers, for the
//! built-in engine (`Git::native`). It uses libgit2's repository discovery with the same ceiling folders
//! (`GIT_CEILING_DIRECTORIES`), the same ownership check (`safe.directory`) and the same repository-format rules.
//! What libgit2 cannot be shown to read the way Git does (an unknown repository extension, `core.worktree`) is
//! `Unsupported`, never a guess.
//!
//! The tests compare each case with the `git rev-parse` of an installed Git (`tests/native_open.rs`); the app never
//! runs it.

use crate::Git;
use crate::model::RepositoryLocation;
use crate::native::{config_has, same_path};
use crate::process::{full_path, git_error, unsupported_error};
use anyhow::Result;
use git2::{ErrorCode, Repository, RepositoryOpenFlags};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// The folder whose `.git` the search from `directory` reaches first (stopping at a ceiling folder), or `directory`
/// itself when there is none. The ownership error names it: that is the folder the user trusts or not, not the
/// subfolder they happened to open.
pub(crate) fn top_level_of(directory: &Path, ceilings: &[&Path]) -> PathBuf {
    for folder in directory.ancestors() {
        if folder != directory && ceilings.iter().any(|ceiling| same_path(ceiling, folder)) {
            break;
        }
        if folder.join(".git").exists() {
            return trimmed(folder);
        }
    }
    trimmed(directory)
}

/// What the person sees when the folder belongs to another user. Not a command to run: the setting is theirs to
/// change in their own Git configuration.
pub(crate) fn ownership_message(top_level: &Path) -> String {
    format!(
        "The folder {} belongs to another user, so Git does not trust it. Add it to the safe.directory list in your \
         Git configuration, or open it while signed in as its owner.",
        top_level.display()
    )
}

/// Whether `core.worktree` of a repository names exactly `folder`, the folder the search found it in. Every submodule
/// Git makes is that case (its own configuration says `worktree = ../../../<path>`, relative to its Git directory,
/// and the `.git` file in `folder` leads to it); an absolute path is the same. A value that names another folder is
/// not read (Git takes that folder as the working tree, wherever the search began), and neither is a linked
/// worktree's (Git ignores the setting there).
pub(crate) fn core_worktree_is(
    config: &git2::Config,
    git_directory: &Path,
    common_directory: &Path,
    folder: &Path,
) -> bool {
    if !same_path(git_directory, common_directory) {
        return false;
    }
    let Ok(value) = config.get_string("core.worktree") else { return false };
    let named = Path::new(&value);
    let resolved = if named.is_absolute() { named.to_path_buf() } else { git_directory.join(named) };
    same_path(&resolved, folder)
}

fn trimmed(path: &Path) -> PathBuf {
    PathBuf::from(full_path(path).to_string_lossy().trim_end_matches(['\\', '/']))
}

/// The location of the repository `path` is in or at, or the error Git gives (`GitError`, exit code 128 for "not a
/// repository"), or `Unsupported`.
pub(crate) fn open(git: &Git, path: &Path) -> Result<RepositoryLocation> {
    let context = git.config_context();
    if let Err(reason) = context.activate() {
        return Err(unsupported_error("open this repository", reason.reason().to_string()));
    }
    let directory = trimmed(path);
    if !directory.is_dir() {
        return Err(git_error(format!("Unable to open {}: the folder does not exist.", directory.display()), -1));
    }
    git.engine().opened.fetch_add(1, Ordering::Relaxed);
    let ceilings: Vec<&Path> = context.ceilings().iter().map(PathBuf::as_path).collect();
    let repository = match Repository::open_ext(&directory, RepositoryOpenFlags::empty(), ceilings) {
        Ok(repository) => repository,
        Err(error) => {
            return Err(open_error(
                &directory,
                &context.ceilings().iter().map(PathBuf::as_path).collect::<Vec<_>>(),
                &error,
            ));
        }
    };
    let git_directory = trimmed(repository.path());
    let common_directory = trimmed(repository.commondir());
    let config = repository.config().map_err(|error| {
        unsupported_error(
            "open this repository",
            format!("the repository's configuration cannot be read ({})", error.message()),
        )
    })?;
    if let Some(decline) = crate::native::unreadable_include(&config) {
        return Err(unsupported_error("open this repository", decline.reason().to_string()));
    }
    if config_has(&config, "core.worktree") {
        let found = top_level_of(&directory, &context.ceilings().iter().map(PathBuf::as_path).collect::<Vec<_>>());
        if !core_worktree_is(&config, &git_directory, &common_directory, &found) {
            return Err(unsupported_error(
                "open this repository",
                "core.worktree names another folder than the one the repository was found in, which is not read yet",
            ));
        }
    }
    if repository.is_bare() {
        return Ok(RepositoryLocation { common_directory, git_directory, worktree_path: None, is_bare: true });
    }
    let Some(workdir) = repository.workdir() else {
        return Err(git_error("Open a checkout directory or a bare repository.", -1));
    };
    // Inside the Git directory (not the checkout): Git says it is not inside a work tree.
    if same_path(&directory, &git_directory) || directory.starts_with(&git_directory) {
        return Err(git_error("Open a checkout directory or a bare repository.", -1));
    }
    Ok(RepositoryLocation { common_directory, git_directory, worktree_path: Some(trimmed(workdir)), is_bare: false })
}

/// Git's message and exit code for what libgit2 reports (`fatal: ...`, 128), or `Unsupported`.
fn open_error(directory: &Path, ceilings: &[&Path], error: &git2::Error) -> anyhow::Error {
    match error.code() {
        ErrorCode::NotFound => git_error("fatal: not a git repository (or any of the parent directories): .git", 128),
        ErrorCode::Owner => git_error(ownership_message(&top_level_of(directory, ceilings)), 128),
        _ if ["extension", "repositoryformatversion", "object format"]
            .iter()
            .any(|word| error.message().contains(word)) =>
        {
            unsupported_error(
                "open this repository",
                format!("the repository format is not supported ({})", error.message()),
            )
        }
        _ => git_error(format!("fatal: {}", error.message()), 128),
    }
}
