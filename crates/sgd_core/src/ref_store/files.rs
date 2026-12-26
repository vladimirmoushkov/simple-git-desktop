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
    let mut files = vec![common.join("packed-refs"), table_list(common)];
    if linked {
        files.push(table_list(git_dir));
        trees.push(git_dir.join("refs"));
    }
    StampInputs { files, trees }
}

/// The files that change when HEAD of the worktree with the Git folder `git_dir` moves. (With a table its list changes
/// with every other reference there too: one refresh too many.)
pub(crate) fn head_stamp_files(git_dir: &Path) -> [PathBuf; 2] {
    [git_dir.join("HEAD"), table_list(git_dir)]
}

const TABLE_LIST: &str = "tables.list";

fn table_list(git_dir: &Path) -> PathBuf {
    git_dir.join("reftable").join(TABLE_LIST)
}

/// What a fingerprint takes of `file` in place of its size and time: of a table list its content. The list keeps its
/// size from one update to the next, and two updates within one tick of the file system's clock give it the same time,
/// but each update writes another name into it. None: another file, or one that cannot be read.
pub(crate) fn content_stamp(file: &Path) -> Option<String> {
    if file.file_name()? != TABLE_LIST {
        return None;
    }
    // (names of digits and ASCII letters)
    Some(crate::held_file::read(file).ok()?.escape_ascii().to_string())
}

/// The files that change when the stash list changes.
pub(crate) fn stash_stamp_files(common: &Path) -> [PathBuf; 4] {
    [
        common.join("logs").join("refs").join("stash"),
        common.join("refs").join("stash"),
        common.join("packed-refs"),
        // The reftable backend keeps references and logs in tables; its table list changes with every update.
        table_list(common),
    ]
}

/// Every `*.lock` under the `refs` folder of `root` (the common folder, or a linked worktree's), and those of its
/// tables: the list's and each table's.
pub(crate) fn loose_locks(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.join("refs"), root.join("reftable")];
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
