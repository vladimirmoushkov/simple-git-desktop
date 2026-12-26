//! Long operations with progress and phase-aware cancellation: port of `GitRepository.Operations.cs`.
//!
//! The local operations of that file (switch, merge, commit and add-worktree "with progress") are the functions of
//! `repository.rs` and `revisions.rs`: with a `progress` callback they run as `TrackedOperation::Local` on the tracked
//! runner (`tracked.rs`) inside the write lock; the cancellation token applies only while waiting for the lock. The
//! transfers (fetch, pull, push, clone and the remote rewrite) belong to the transport module.
//!
//! What a tracked run needs from here is `lock_residue`.

use crate::model::RepositoryLocation;
use crate::native_write::left_name;
use crate::ref_store::files::{HEAD_LOCK, PACKED_LOCK, loose_locks};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Lock files created since `since` (what a stopped Git could leave behind): `index.lock`, `packed-refs.lock`,
/// `config.lock`, `shallow.lock`, `HEAD.lock`, `FETCH_HEAD.lock` and any `*.lock` under `refs`, in the common and
/// the Git directory. C#: `LockResidue`.
pub fn lock_residue(location: &RepositoryLocation, since: SystemTime) -> Vec<PathBuf> {
    let threshold = since.checked_sub(Duration::from_secs(1)).unwrap_or(since);
    let mut found = Vec::new();
    let mut check = |path: PathBuf| {
        if path.as_os_str().as_encoded_bytes().ends_with(left_name::SPARE.as_bytes()) {
            // (it has the times of the file it was made for)
            found.push(path);
        } else if let Ok(metadata) = std::fs::metadata(&path)
            && metadata.is_file()
            && left_name::is_held(&path)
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
        for name in ["index.lock", PACKED_LOCK, "config.lock", "shallow.lock", HEAD_LOCK, "FETCH_HEAD.lock"] {
            check(root.join(name));
        }
        loose_locks(root).into_iter().for_each(&mut check);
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
        // the second name that a killed process left (it has the times of an old file)
        std::fs::hard_link(&old, git.join("refs").join("heads").join("side.sgd-spare.lock")).unwrap();
        let location = RepositoryLocation {
            common_directory: git.clone(),
            git_directory: git.clone(),
            worktree_path: Some(root.clone()),
            is_bare: false,
        };
        let mut found = lock_residue(&location, since);
        found.sort();
        let heads = git.join("refs").join("heads");
        assert_eq!(found, [git.join("index.lock"), heads.join("main.lock"), heads.join("side.sgd-spare.lock")]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
