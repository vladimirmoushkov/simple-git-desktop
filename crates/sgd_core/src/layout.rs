//! Finds the Git and common directories of a checkout root without starting Git, for the plain layouts Git itself
//! creates. Port of `RepositoryLayout.cs`.

use crate::model::RepositoryLocation;
use crate::process::full_path;
use std::path::{Path, PathBuf};

fn trim_separator(path: &Path) -> PathBuf {
    PathBuf::from(path.to_string_lossy().trim_end_matches(['\\', '/']))
}

/// A `.git` directory, or a `.git` file ("gitdir: ...") of a linked worktree with a `commondir` file. Anything else
/// returns None and callers use Git's command line. C#: `RepositoryLayout.Locate`.
pub fn locate(checkout: &Path) -> Option<RepositoryLocation> {
    let root = trim_separator(&full_path(checkout));
    let dot_git = root.join(".git");
    let git_directory = if dot_git.is_dir() {
        dot_git
    } else if dot_git.is_file() {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let text = text.trim_end_matches(['\r', '\n']);
        let target = text.strip_prefix("gitdir: ")?;
        if text.contains('\n') {
            return None;
        }
        full_path(root.join(target))
    } else {
        return None;
    };

    if !git_directory.join("HEAD").is_file() {
        return None;
    }
    let mut common = git_directory.clone();
    let common_file = git_directory.join("commondir");
    if common_file.is_file() {
        let text = std::fs::read_to_string(&common_file).ok()?;
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() || text.contains('\n') {
            return None;
        }
        common = full_path(git_directory.join(text));
    }
    common.join("objects").is_dir().then(|| RepositoryLocation {
        common_directory: trim_separator(&common),
        git_directory: trim_separator(&git_directory),
        worktree_path: Some(root),
        is_bare: false,
    })
}
