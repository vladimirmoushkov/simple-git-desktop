//! A Git LFS file that is about to be replaced or removed. The working file may hold the only copy of its content: Git and
//! git-lfs compare it with its pointer and let it go, whether the store has the object or not. Here the content is in the
//! store before the file goes.
//!
//! What the index says about the file (size and times) proves nothing here, and neither does the cache of the status: the
//! file is read again, always.

use super::pointer::{self, Pointer};
use super::store::{self, Held, Reading, Store};
use std::fs::File;
use std::io::{ErrorKind, Read, Result};
use std::path::Path;

/// What a working file is, compared with the blob in the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum State {
    /// The blob byte for byte (a pointer that was never replaced by the content): nothing to lose.
    Blob,
    /// The content the blob is the pointer of.
    Content(Pointer),
    /// Something else: somebody's change.
    Changed,
}

/// Reads `file` and compares it with the `blob` its index entry names. `worktree` is the blob as it is
/// written without Git LFS (its line ends converted).
pub(crate) fn state(file: &Path, blob: &[u8], worktree: &[u8], reading: &Reading) -> Result<State> {
    let size = std::fs::symlink_metadata(file)?.len();
    let pointer = pointer::decode(blob).or_else(|| pointer::decode(worktree));
    // (content that never was made a pointer: git-lfs would make one of it now, which is a change; nothing stays nothing)
    let Some(pointer) = pointer else {
        return Ok(if size == 0 && blob.is_empty() { State::Blob } else { State::Changed });
    };
    if size < pointer::LIMIT as u64 {
        let mut bytes = Vec::new();
        File::open(file)?.read_to_end(&mut bytes)?;
        if bytes == blob || bytes == worktree {
            return Ok(State::Blob);
        }
    }
    if size != pointer.size {
        return Ok(State::Changed);
    }
    let (oid, read) =
        store::copy(store::one_more(File::open(file)?, size), &mut std::io::sink(), &|| reading.is_cancelled())?;
    Ok(if oid == pointer.oid && read == pointer.size { State::Content(pointer) } else { State::Changed })
}

/// Whether the store lacks the content, so that [`keep`] has to put it there. An object that is there is flushed. (As with
/// [`keep`], its name is on the disk after [`Reading::settle_folders`].)
pub(crate) fn is_only_copy(store: &Store, pointer: &Pointer, reading: &Reading) -> Result<bool> {
    // (an empty content is in no store)
    if pointer.size == 0 {
        return Ok(false);
    }
    if !matches!(store.look(pointer, reading)?, Held::Good(_)) {
        return Ok(true);
    }
    store.settle(&pointer.oid, None, reading).map(|()| false)
}

/// Puts the content of `file` into the store. Err: why the file has to stay.
pub(crate) fn keep(
    store: &Store,
    file: &Path,
    pointer: &Pointer,
    reading: &Reading,
) -> std::result::Result<(), String> {
    store.keep(file, pointer, reading).map_err(|error| match error.kind() {
        ErrorKind::InvalidData => "it was changed meanwhile".to_string(),
        _ => format!("its content could not be stored with the Git LFS objects: {error}"),
    })
}
