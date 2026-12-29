//! Where the engine keeps its references: HEAD, the branches, `refs/stash`, the pseudo references and their logs. Whatever
//! reads or writes them without libgit2's own functions belongs here, so that the reftable format can come in at one place.
//! Files are read and written; a reftable is read, and every write to one is refused (`write_guard`).

mod batch;
pub(crate) mod files;
pub mod head;
mod listing;
mod logs;
pub(crate) mod own_names;
pub(crate) mod packed_order;
pub mod refs;
mod replaced;
pub(crate) mod stash_log;

pub(crate) use batch::{Batch, ref_error, update, update_ref};
pub(crate) use listing::{
    BRANCHES, Found, TOO_LONG, all_below, as_far_as_readable, branches_below, branches_to_show, is_a_name, loose_below,
    meets_another, names_and_shut, one_spelling, stored_alike, why_not_all,
};
pub(crate) use logs::{
    StagedLog, log_file, log_identity, logs_head, record_orig_head, record_reset_line, record_reset_to_head,
    remove_log, remove_logs, take_back_ref,
};
pub(crate) use replaced::{has_replaced, replaces_an_object, why_replaced};

// what the modules below reach as `super::..`
use crate::native_write::flush::Own;
use crate::native_write::{failpoint, fatal, identity, index_txn, lock_error, lock_file, merge_state};
use crate::object_id::Format;
use anyhow::Result;
use std::path::Path;

/// Whether the repository with this common folder keeps its references in reftables instead of files.
pub(crate) fn has_tables(common: &Path) -> bool {
    common.join("reftable").is_dir()
}

/// Whether the repository with this Git folder keeps its references in something else than files, by its configuration
/// (`extensions.refStorage` in its [`own_extensions`](crate::object_id::own_extensions)), as Git decides it.
pub(crate) fn tables_named_in(own: &Result<git2::Config, git2::Error>) -> Result<bool, git2::Error> {
    let storage = crate::object_id::extension_in(own, "refstorage")?;
    Ok(storage.is_some_and(|storage| !storage.eq_ignore_ascii_case("files")))
}

/// What HEAD holds in the Git folder `git_dir`: a worktree's own folder, the common one for the main worktree, or a
/// submodule's. As Git writes its file: `ref: <name>`, or an id, and a line break. `NotFound` only when files are used and
/// there is none; a table that cannot be read, or has no HEAD, is another error, never "no HEAD".
pub(crate) fn head_text(git_dir: &Path) -> std::io::Result<String> {
    String::from_utf8(head_bytes(git_dir)?).map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

/// [`head_text`] as bytes, for the readers that go on when it is not UTF-8.
pub(crate) fn head_bytes(git_dir: &Path) -> std::io::Result<Vec<u8>> {
    let path = git_dir.join("HEAD");
    if let Some(name) = named_by_link(&path) {
        return Ok([b"ref: ", name.as_slice(), b"\n"].concat());
    }
    let file = crate::held_file::read(path)?;
    if file.trim_ascii_end() == HEAD_BESIDE_TABLES || uses_tables(git_dir)? {
        return record(git_dir, b"HEAD")?.ok_or_else(|| std::io::Error::other("the reference table has no HEAD"));
    }
    Ok(file)
}

/// The reference that HEAD names as a symbolic link (`core.preferSymlinkRefs`, old repositories). Git takes the link's
/// text for the name and does not follow it: in a linked worktree it leads nowhere. Any other link is followed.
fn named_by_link(head: &Path) -> Option<Vec<u8>> {
    let target = crate::paths::name_bytes(std::fs::read_link(head).ok()?.as_os_str())?;
    let valid = std::str::from_utf8(&target).map_or(true, git2::Reference::is_valid_name);
    (target.starts_with(b"refs/") && valid).then_some(target)
}

/// Whether the worktree with this Git folder has its own references in a table: the folder is there, and the
/// configuration names it.
pub(crate) fn uses_tables(git_dir: &Path) -> std::io::Result<bool> {
    Ok(has_tables(git_dir) && tables_named_in(&crate::object_id::own_extensions(git_dir)).map_err(unread_table)?)
}

/// What Git leaves in the file `HEAD` of each worktree when the real one is in a table. No branch can have this name.
const HEAD_BESIDE_TABLES: &[u8] = b"ref: refs/heads/.invalid";

/// What a table has for `name`, in the words of a reference's file.
pub(crate) fn record(git_dir: &Path, name: &[u8]) -> std::io::Result<Option<Vec<u8>>> {
    let ids = Format::named_in(&crate::object_id::own_extensions(git_dir)).map_err(unread_table)?;
    let read = || git2::reftable_read(git_dir, ids.to_git2(), name);
    let value = crate::held_file::read_tables(git_dir, read).map_err(unread_table)?;
    Ok(value.map(|value| match value {
        git2::RefValue::Symbolic(name) => [b"ref: ", name.as_slice(), b"\n"].concat(),
        git2::RefValue::Id(id) => format!("{id}\n").into_bytes(),
    }))
}

/// (never `NotFound`, which the readers of files take for "there is none")
fn unread_table(error: git2::Error) -> std::io::Error {
    std::io::Error::other(format!("the reference table cannot be read: {}", error.message()))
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
    pub(crate) fn name(self) -> &'static str {
        match self {
            Pseudo::OrigHead => "ORIG_HEAD",
            Pseudo::CherryPickHead => "CHERRY_PICK_HEAD",
            Pseudo::RevertHead => "REVERT_HEAD",
            Pseudo::AutoMerge => "AUTO_MERGE",
        }
    }
}

/// Whether the worktree with the Git folder `git_dir` has this pseudo reference; an error when its table cannot be read.
pub(crate) fn pseudo_is_set(git_dir: &Path, which: Pseudo) -> std::io::Result<bool> {
    match uses_tables(git_dir)? {
        true => Ok(record(git_dir, which.name().as_bytes())?.is_some()),
        false => Ok(git_dir.join(which.name()).is_file()),
    }
}

/// [`pseudo_is_set`] for a caller without a way to say an error: what cannot be read counts as set, so that it stops
/// rather than goes on over an operation it did not see.
pub(crate) fn has_pseudo(git_dir: &Path, which: Pseudo) -> bool {
    pseudo_is_set(git_dir, which).unwrap_or(true)
}

/// What it holds, as Git writes its file: an id and a line break. `NotFound` only when it is not set.
pub(crate) fn pseudo_bytes(git_dir: &Path, which: Pseudo) -> std::io::Result<Vec<u8>> {
    match uses_tables(git_dir)? {
        true => record(git_dir, which.name().as_bytes())?.ok_or_else(|| std::io::ErrorKind::NotFound.into()),
        false => crate::held_file::read(git_dir.join(which.name())),
    }
}

/// Whether anything of that name is there, a folder too (or a table that cannot be read, as [`has_pseudo`]).
pub(crate) fn pseudo_exists(git_dir: &Path, which: Pseudo) -> bool {
    match uses_tables(git_dir) {
        Ok(false) => git_dir.join(which.name()).exists(),
        _ => has_pseudo(git_dir, which),
    }
}

/// Removes it, if it is there.
pub(crate) fn remove_pseudo(git_dir: &Path, which: Pseudo) {
    let _ = std::fs::remove_file(git_dir.join(which.name()));
}

/// Sets it to `id`, under a lock of its own.
pub(crate) fn set_pseudo(git_dir: &Path, which: Pseudo, id: git2::Oid) -> Result<()> {
    let own = match which {
        Pseudo::OrigHead | Pseudo::AutoMerge => Own::PseudoReference,
        _ => Own::PickHead,
    };
    merge_state::write_file(&git_dir.join(which.name()), format!("{id}\n").as_bytes(), Some(own))
}
