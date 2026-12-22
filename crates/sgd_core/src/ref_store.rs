//! Where the engine keeps its references: HEAD, the branches, `refs/stash`, the pseudo references and their logs. Whatever
//! reads or writes them without libgit2's own functions belongs here, so that the reftable format can come in at one place.
//! Today there is one backend, Git's files, and repositories with reftables are refused when they are opened
//! (`native_open.rs`).

pub(crate) mod files;
pub mod head;
mod logs;
pub mod refs;
pub(crate) mod stash_log;

pub(crate) use logs::{StagedLog, remove_log};

// what the modules below reach as `super::..`
use crate::native_write::{failpoint, fatal, identity, index_txn, lock_error, lock_file, merge_state};
use anyhow::Result;
use git2::{Repository, Signature};
use identity::Ident;
use std::path::Path;

/// Whether the repository with this common folder keeps its references in reftables instead of files.
pub(crate) fn has_tables(common: &Path) -> bool {
    common.join("reftable").is_dir()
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

/// Sets it to `id`, under a lock of its own.
pub(crate) fn set_pseudo(git_dir: &Path, which: Pseudo, id: git2::Oid) -> Result<()> {
    merge_state::write_file(&git_dir.join(which.name()), format!("{id}\n").as_bytes())
}

/// One ref update with the reflog identity given directly (libgit2 would take `user.name` and `user.email`, or
/// "unknown", which is not what Git does when `committer.*` or the environment name someone else). The ref is locked
/// first and its value checked under the lock: `expected` is the value it must have (`None`: it must not exist), so a
/// competing writer that won is never overwritten. Errors keep libgit2's codes (`Locked`, `Modified`, `Exists`).
pub(crate) fn update_ref(
    repo: &Repository,
    name: &str,
    new: git2::Oid,
    expected: Option<git2::Oid>,
    who: &Ident,
    message: &str,
) -> std::result::Result<(), git2::Error> {
    let signature = Signature::now(&who.name, &who.email)?;
    let mut transaction = repo.transaction()?;
    transaction.lock_ref(name)?;
    let current = match repo.find_reference(name) {
        Ok(reference) => reference.target(),
        Err(e) if e.code() == git2::ErrorCode::NotFound => None,
        Err(e) => return Err(e),
    };
    if current != expected {
        let (code, what) = if expected.is_none() {
            (git2::ErrorCode::Exists, "already exists")
        } else {
            (git2::ErrorCode::Modified, "is at a different value than expected")
        };
        return Err(git2::Error::new(code, git2::ErrorClass::Reference, format!("reference '{name}' {what}")));
    }
    transaction.set_target(name, new, Some(&signature), message)?;
    transaction.commit()
}
