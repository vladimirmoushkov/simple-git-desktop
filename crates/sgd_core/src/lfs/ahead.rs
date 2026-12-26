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
use crate::native_write::lock_owner::volume_allows_recovery;
use crate::native_write::sharing;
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
        // (`lfs/tmp` itself is asked: it may be a link to another disk)
        let waiting = store.root().join(waiting::FOLDER);
        let is_possible = needed >= LEAST
            && self.all().is_none()
            && sharing::create_lfs_folders(&waiting).is_ok()
            // (a network disk doesn't always say that its server has access lists)
            && volume_allows_recovery(&waiting)
            && space::same_disk(workdir, &waiting)
            // (most folders are like the top one, so a copy that can't be used is rarely made)
            && makes_files_as(workdir, &waiting)
            && failpoint("lfs:ahead").is_ok();
        if !is_possible {
            return;
        }
        // (before the look at the room: the copies of a killed process may have taken it)
        waiting::sweep(store, SystemTime::now());
        if space::free(&waiting).is_some_and(|free| free >= needed.saturating_add(SPARE)) {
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
        // The date of the move, as a file has that is written now: with the earlier one of the copy, what a build made
        // meanwhile of the old file would look newer than this one.
        File::options().write(true).open(copy.path()).and_then(|file| file.set_modified(SystemTime::now())).ok()?;
        let dated = seen(copy.path()).filter(|dated| dated.0 == known.0 && dated.1.0 == known.1.0)?;
        moves(copy.path(), to).ok()?;
        // (its old name is gone, so nothing is removed by it)
        drop(copy);
        let meta = std::fs::symlink_metadata(to).ok();
        // the new name changes one of the times; the rest is that of the file which was hashed
        let is_it = seen(to).is_some_and(|now| now.0 == dated.0 && now.1.0 == dated.1.0 && now.1.1 == dated.1.1);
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
    has_a_list(|kind| {
        // SAFETY: two NUL-terminated names; without room for the answer the call only gives its size.
        let size = unsafe { libc::getxattr(name.as_ptr(), kind.as_ptr(), std::ptr::null_mut(), 0) };
        if size >= 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    })
}

/// Whether `ask` finds an access list of any kind. True where it can't tell. (The kinds of NFSv4 have no part that is only
/// for new files, so any list of theirs counts.)
#[cfg(target_os = "linux")]
fn has_a_list(ask: impl Fn(&std::ffi::CStr) -> std::io::Result<()>) -> bool {
    [c"system.posix_acl_default", c"system.nfs4_acl", c"system.nfs4_acl_xdr"].into_iter().any(|kind| match ask(kind) {
        Ok(()) => true,
        // (none, or a disk without lists of this kind)
        Err(error) => !matches!(error.raw_os_error(), Some(libc::ENODATA | libc::ENOTSUP)),
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::native_write::lock_owner::set_volume_allows_recovery;
    use std::path::PathBuf;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("sgd-lfs-ahead-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("lfs")).unwrap();
        folder
    }

    #[test]
    fn an_access_list_of_any_kind_counts() {
        let none = |code: i32| Err(std::io::Error::from_raw_os_error(code));
        assert!(!has_a_list(|_| none(libc::ENOTSUP)));
        assert!(!has_a_list(|_| none(libc::ENODATA)));
        assert!(has_a_list(|_| none(libc::EACCES)), "it can't be told");
        for there in [c"system.posix_acl_default", c"system.nfs4_acl", c"system.nfs4_acl_xdr"] {
            assert!(has_a_list(|kind| if kind == there { Ok(()) } else { none(libc::ENOTSUP) }), "{there:?}");
        }
    }

    #[test]
    fn copies_are_made_only_where_the_move_can_use_them() {
        let folder = folder("allow");
        let store = Store::of(&folder);
        let is_allowed = |is_local: bool| {
            set_volume_allows_recovery(Some(is_local));
            let copies = Copies::default();
            copies.allow(&store, &folder, LEAST);
            set_volume_allows_recovery(None);
            copies.all().is_some()
        };
        assert!(is_allowed(true), "the premise");
        assert!(!is_allowed(false), "a network disk");
        // `lfs/tmp` is on another disk, which has room (nothing is written there)
        std::fs::remove_dir(folder.join("lfs/tmp")).unwrap();
        std::os::unix::fs::symlink("/dev", folder.join("lfs/tmp")).unwrap();
        assert!(!is_allowed(true), "another disk");
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The disk is full of the copies of killed processes: they go before it is asked for room.
    #[test]
    fn what_a_killed_process_left_goes_also_without_room() {
        let folder = folder("room");
        let waiting = folder.join("lfs/tmp");
        std::fs::create_dir(&waiting).unwrap();
        let left = File::create(waiting.join("sgd-4194301-1")).unwrap();
        left.set_modified(SystemTime::now() - std::time::Duration::from_secs(25 * 60 * 60)).unwrap();
        set_volume_allows_recovery(Some(true));
        let copies = Copies::default();
        copies.allow(&Store::of(&folder), &folder, u64::MAX);
        set_volume_allows_recovery(None);
        assert!(copies.all().is_none(), "the premise: no disk has this room");
        assert_eq!(std::fs::read_dir(&waiting).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_copy_that_is_changed_while_it_gets_its_name_is_not_taken() {
        use std::io::Write;
        let folder = folder("changed");
        let store = Store::of(&folder);
        let to = folder.join("file");
        for is_changed in [false, true] {
            let mut copy = Waiting::copy(&store, &b"content"[..], &|| false, &|_| {}).unwrap();
            copy.rest().unwrap();
            let known = seen(copy.path()).unwrap();
            let ahead = Ahead(Arc::new(Mutex::new(Some((copy, known)))));
            let placed = ahead.place(&to, |from, to| {
                if is_changed {
                    File::options().write(true).open(from)?.write_all(b"another")?;
                }
                std::fs::rename(from, to)
            });
            assert_eq!((placed.is_some(), to.exists()), (!is_changed, !is_changed));
            let _ = std::fs::remove_file(&to);
        }
        let _ = std::fs::remove_dir_all(&folder);
    }
}
