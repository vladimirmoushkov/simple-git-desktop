//! A large object is read once for a working file: while the proof reads it, the same bytes go into a copy in `lfs/tmp`,
//! and the move only gives that copy its name. Without one the object is read twice, for the proof and for the file.
//!
//! The copy is an offer. Where it can't be made, or the file would not be like one that is made in its folder, the file is
//! written as always ([`super::smudge::Source::write_to`]). One that is not used goes with its last owner.

use super::pointer::Pointer;
use super::space;
use super::store::{Reading, Seen, Store, one_more, seen};
use super::waiting::{self, Waiting};
use crate::native_write::failpoint;
use std::collections::HashMap;
use std::fs::{File, Metadata};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

/// From this size on a copy is made: below it the two renames cost what the second read does.
const LEAST: u64 = 1024 * 1024;

/// Room that stays free on the disk beside the copies.
const SPARE: u64 = 256 * 1024 * 1024;

/// The copy of one object, until one file takes it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Ahead(Arc<Mutex<Option<(Waiting, Seen)>>>);

/// (Two files are to be written from the same source, whether a copy is there or not.)
impl PartialEq for Ahead {
    fn eq(&self, _: &Ahead) -> bool {
        true
    }
}

impl Eq for Ahead {}

/// The copies of one operation, by the digests. None: no copies are made.
#[derive(Default)]
pub(crate) struct Copies(Mutex<Option<HashMap<String, Ahead>>>);

impl Copies {
    fn all(&self) -> std::sync::MutexGuard<'_, Option<HashMap<String, Ahead>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Copies are made from here on, if `workdir` is on the disk of `store` and that has room for all of them: until the
    /// move begins they are there beside every old file. `needed`: what they and the objects that are kept need at most.
    pub(crate) fn allow(&self, store: &Store, workdir: &Path, needed: u64) {
        // (most folders are like the top one, so a copy that can't be used is rarely made)
        let is_possible = needed >= LEAST
            && std::fs::create_dir_all(store.root().join(waiting::FOLDER)).is_ok()
            && makes_files_as(workdir, &store.root().join(waiting::FOLDER))
            && space::same_disk(workdir, store.root())
            && failpoint("lfs:ahead").is_ok()
            && space::free(store.root()).is_some_and(|free| free >= needed.saturating_add(SPARE));
        if is_possible && self.all().is_none() {
            waiting::sweep(store, SystemTime::now());
            *self.all() = Some(HashMap::new());
        }
    }

    /// The copy that was made of the object `oid`, if any.
    pub(crate) fn of(&self, oid: &str) -> Ahead {
        self.all().as_ref().and_then(|all| all.get(oid)).cloned().unwrap_or_default()
    }

    /// Reads `object` into a copy. The digest and the size of what was read; None: read it without one.
    pub(super) fn read(
        &self,
        store: &Store,
        object: &Path,
        wanted: &Pointer,
        reading: &Reading,
    ) -> Option<std::io::Result<(String, u64)>> {
        if wanted.size < LEAST || self.all().as_ref().is_none_or(|all| all.contains_key(&wanted.oid)) {
            return None;
        }
        let from = File::open(object).ok()?;
        let copied = Waiting::copy(store, one_more(from, wanted.size), &|| reading.is_cancelled(), &|_| {});
        let mut copy = match copied {
            Ok(copy) => copy,
            Err(error) if super::store::was_cancelled(&error) => return Some(Err(error)),
            Err(_) => return None,
        };
        let found = (copy.oid.clone(), copy.size);
        // (closed, so that a thousand of them hold no thousand open files)
        if found.0 == wanted.oid
            && found.1 == wanted.size
            && copy.rest().is_ok()
            && let Some(known) = seen(copy.path())
            && let Some(all) = self.all().as_mut()
        {
            all.insert(found.0.clone(), Ahead(Arc::new(Mutex::new(Some((copy, known))))));
        }
        Some(Ok(found))
    }
}

impl Ahead {
    pub(crate) fn is_there(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).is_some()
    }

    /// Gives the copy the free name `to`, for a file that is not executable, and says what the file is like. None: the file
    /// is to be written, and nothing has the name.
    pub(crate) fn place(&self, to: &Path, moves: impl Fn(&Path, &Path) -> std::io::Result<()>) -> Option<Metadata> {
        let (copy, known) = self.0.lock().unwrap_or_else(PoisonError::into_inner).take()?;
        if seen(copy.path()) != Some(known) || !makes_files_as(to.parent()?, copy.path().parent()?) {
            return None;
        }
        moves(copy.path(), to).ok()?;
        // (its old name is gone, so nothing is removed by it)
        drop(copy);
        let meta = std::fs::symlink_metadata(to).ok();
        // the new name changes one of the times; the rest is that of the file which was hashed
        let is_it = seen(to).is_some_and(|now| now.0 == known.0 && now.1.0 == known.1.0 && now.1.1 == known.1.1);
        if !is_it {
            let _ = std::fs::remove_file(to);
            return None;
        }
        meta
    }
}

/// Whether a file made in `folder` would have the owner and the rights of one made in `other`.
#[cfg(target_os = "linux")]
fn makes_files_as(folder: &Path, other: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(here), Ok(there)) = (std::fs::metadata(folder), std::fs::metadata(other)) else { return false };
    // (a folder's group counts only with the bit; without it a file has the group of the process)
    let group = |meta: &Metadata| (meta.mode() & 0o2000 != 0).then(|| meta.gid());
    group(&here) == group(&there) && !has_rules_for_new_files(folder) && !has_rules_for_new_files(other)
}

/// (Not looked at yet: which rights a renamed file keeps. So no copy is made there.)
#[cfg(not(target_os = "linux"))]
fn makes_files_as(_: &Path, _: &Path) -> bool {
    false
}

/// An access list that new files in `folder` inherit. True where that can't be told.
#[cfg(target_os = "linux")]
fn has_rules_for_new_files(folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(name) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else { return true };
    // SAFETY: two NUL-terminated names; without room for the answer the call only gives its size.
    let size = unsafe { libc::getxattr(name.as_ptr(), c"system.posix_acl_default".as_ptr(), std::ptr::null_mut(), 0) };
    // (a disk without such lists has none)
    size >= 0 || !matches!(std::io::Error::last_os_error().raw_os_error(), Some(libc::ENODATA | libc::ENOTSUP))
}
