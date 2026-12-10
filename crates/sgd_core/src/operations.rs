//! Long operations with progress and phase-aware cancellation: port of `GitRepository.Operations.cs`.
//!
//! The local operations of that file (switch, merge, commit and add-worktree "with progress") are the functions of
//! `repository.rs` and `revisions.rs`: in C# they differ from the plain ones only by reporting `GitProgress` and by
//! the cancellation token that applies while waiting for another write. Both arrive with the process runner's
//! tracked run (cancellation, progress), see the `TODO(progress)` and `TODO(cancel)` comments there. The transfers
//! (fetch, pull, push, clone and the remote rewrite) belong to the transport module.
//!
//! What a tracked run needs from here is `lock_residue`.

use crate::model::RepositoryLocation;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Lock files created since `since` (what a stopped Git could leave behind): `index.lock`, `packed-refs.lock`,
/// `config.lock`, `shallow.lock`, `HEAD.lock`, `FETCH_HEAD.lock` and any `*.lock` under `refs`, in the common and
/// the Git directory. C#: `LockResidue`.
pub fn lock_residue(location: &RepositoryLocation, since: SystemTime) -> Vec<PathBuf> {
    let threshold = since.checked_sub(Duration::from_secs(1)).unwrap_or(since);
    let mut found = Vec::new();
    let mut check = |path: PathBuf| {
        if let Ok(metadata) = std::fs::metadata(&path)
            && metadata.is_file()
            && metadata.created().or_else(|_| metadata.modified()).is_ok_and(|created| created >= threshold)
        {
            found.push(path);
        }
    };
    let mut roots: Vec<&Path> = vec![&location.common_directory];
    if !same_directory(&location.git_directory, &location.common_directory) {
        roots.push(&location.git_directory);
    }
    for root in roots {
        for name in ["index.lock", "packed-refs.lock", "config.lock", "shallow.lock", "HEAD.lock", "FETCH_HEAD.lock"] {
            check(root.join(name));
        }
        let mut pending = vec![root.join("refs")];
        while let Some(directory) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&directory) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    pending.push(path);
                } else if path.extension().is_some_and(|extension| extension == "lock") {
                    check(path);
                }
            }
        }
    }
    found
}

/// The default comparer of `Distinct(PathText.DefaultComparer)`: case-insensitive on Windows and macOS.
fn same_directory(left: &Path, right: &Path) -> bool {
    let (left, right) = (left.to_string_lossy(), right.to_string_lossy());
    if cfg!(windows) || cfg!(target_os = "macos") { left.to_lowercase() == right.to_lowercase() } else { left == right }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_files_created_since_a_moment_are_reported() {
        let root = std::env::temp_dir().join(format!("simplegit-lock-residue-{}", std::process::id()));
        let git = root.join(".git");
        std::fs::create_dir_all(git.join("refs").join("heads")).unwrap();
        let old = git.join("config.lock");
        std::fs::write(&old, "").unwrap();
        std::thread::sleep(Duration::from_millis(2200));
        let since = SystemTime::now();
        std::fs::write(git.join("index.lock"), "").unwrap();
        std::fs::write(git.join("refs").join("heads").join("main.lock"), "").unwrap();
        std::fs::write(git.join("refs").join("heads").join("main"), "").unwrap();
        let location = RepositoryLocation {
            common_directory: git.clone(),
            git_directory: git.clone(),
            worktree_path: Some(root.clone()),
            is_bare: false,
        };
        let mut found = lock_residue(&location, since);
        found.sort();
        assert_eq!(found, [git.join("index.lock"), git.join("refs").join("heads").join("main.lock")]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
