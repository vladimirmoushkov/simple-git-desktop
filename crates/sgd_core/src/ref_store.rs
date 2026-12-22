//! Where the engine keeps its references: HEAD, the branches, `refs/stash`, the pseudo references and their logs. Whatever
//! reads or writes them without libgit2's own functions belongs here, so that the reftable format can come in at one place.
//! Today there is one backend, Git's files, and repositories with reftables are refused when they are opened
//! (`native_open.rs`).

mod batch;
pub(crate) mod files;
pub mod head;
mod logs;
pub mod refs;
pub(crate) mod stash_log;

pub(crate) use batch::{Batch, ref_error, update, update_ref};
pub(crate) use logs::{StagedLog, log_file, log_identity, record_reset_to_head, remove_log};

// what the modules below reach as `super::..`
use crate::native_write::{failpoint, fatal, identity, index_txn, lock_error, lock_file, merge_state};
use anyhow::Result;
use std::path::Path;

/// Whether the repository with this common folder keeps its references in reftables instead of files.
pub(crate) fn has_tables(common: &Path) -> bool {
    common.join("reftable").is_dir()
}

/// Whether the repository with this Git folder keeps its references in something else than files, by its configuration
/// (`extensions.refStorage` in its [`own_config`](crate::object_id::own_config)), as Git decides it.
pub(crate) fn tables_named_in(own: &Result<git2::Config, git2::Error>) -> Result<bool, git2::Error> {
    let storage = match own {
        Ok(config) => config.get_string("extensions.refstorage"),
        Err(error) => Err(git2::Error::new(error.code(), error.class(), error.message())),
    };
    match storage {
        Ok(storage) => Ok(!storage.eq_ignore_ascii_case("files")),
        Err(error) if error.code() == git2::ErrorCode::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// What HEAD holds in the Git folder `git_dir`: a worktree's own folder, the common one for the main worktree, or a
/// submodule's. As Git writes its file: `ref: <name>`, or an id, and a line break.
pub(crate) fn head_text(git_dir: &Path) -> std::io::Result<String> {
    std::fs::read_to_string(git_dir.join("HEAD"))
}

/// [`head_text`] as bytes, for the readers that go on when it is not UTF-8.
pub(crate) fn head_bytes(git_dir: &Path) -> std::io::Result<Vec<u8>> {
    std::fs::read(git_dir.join("HEAD"))
}

/// The pseudo references the engine reads and writes itself: each worktree has its own. (`MERGE_HEAD` and `FETCH_HEAD` are
/// not here: they are files in every format.)
#[derive(Clone, Copy)]
pub(crate) enum Pseudo {
    OrigHead,
    CherryPickHead,
    RevertHead,
    AutoMerge,
}

impl Pseudo {
    fn name(self) -> &'static str {
        match self {
            Pseudo::OrigHead => "ORIG_HEAD",
            Pseudo::CherryPickHead => "CHERRY_PICK_HEAD",
            Pseudo::RevertHead => "REVERT_HEAD",
            Pseudo::AutoMerge => "AUTO_MERGE",
        }
    }
}

/// Whether the worktree with the Git folder `git_dir` has this pseudo reference.
pub(crate) fn has_pseudo(git_dir: &Path, which: Pseudo) -> bool {
    git_dir.join(which.name()).is_file()
}

/// What it holds, as Git writes its file: an id and a line break.
pub(crate) fn pseudo_bytes(git_dir: &Path, which: Pseudo) -> std::io::Result<Vec<u8>> {
    std::fs::read(git_dir.join(which.name()))
}

/// Whether anything of that name is there, a folder too.
pub(crate) fn pseudo_exists(git_dir: &Path, which: Pseudo) -> bool {
    git_dir.join(which.name()).exists()
}

/// Removes it, if it is there.
pub(crate) fn remove_pseudo(git_dir: &Path, which: Pseudo) {
    let _ = std::fs::remove_file(git_dir.join(which.name()));
}

/// Sets it to `id`, under a lock of its own.
pub(crate) fn set_pseudo(git_dir: &Path, which: Pseudo, id: git2::Oid) -> Result<()> {
    merge_state::write_file(&git_dir.join(which.name()), format!("{id}\n").as_bytes())
}
