//! Which files hold the references: what a fingerprint of the repository looks at, and the locks a stopped Git could
//! leave there.

use std::path::{Path, PathBuf};

/// The lock of `packed-refs`, in the common folder.
pub(crate) const PACKED_LOCK: &str = "packed-refs.lock";
/// The lock of HEAD, in the folder of each worktree.
pub(crate) const HEAD_LOCK: &str = "HEAD.lock";

/// The files whose size and write time tell that a reference changed.
pub(crate) struct StampInputs {
    /// Single files.
    pub files: Vec<PathBuf>,
    /// Folders, with every file below them.
    pub trees: Vec<PathBuf>,
}

/// What to look at for the references of the worktree with the Git folder `git_dir`; `linked`: it is not the main one.
pub(crate) fn stamp_inputs(common: &Path, git_dir: &Path, linked: bool) -> StampInputs {
    let mut trees = vec![common.join("refs")];
    if linked {
        trees.push(git_dir.join("refs"));
    }
    StampInputs { files: vec![common.join("packed-refs")], trees }
}

/// The file that changes when HEAD of the worktree with the Git folder `git_dir` moves.
pub(crate) fn head_stamp_file(git_dir: &Path) -> PathBuf {
    git_dir.join("HEAD")
}

/// The files that change when the stash list changes.
pub(crate) fn stash_stamp_files(common: &Path) -> [PathBuf; 4] {
    [
        common.join("logs").join("refs").join("stash"),
        common.join("refs").join("stash"),
        common.join("packed-refs"),
        // The reftable backend keeps references and logs in tables; its table list changes with every update.
        common.join("reftable").join("tables.list"),
    ]
}

/// Every `*.lock` under the `refs` folder of `root` (the common folder, or a linked worktree's).
pub(crate) fn loose_locks(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.join("refs")];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "lock") {
                found.push(path);
            }
        }
    }
    found
}
