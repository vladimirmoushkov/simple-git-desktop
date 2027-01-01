//! The one place that changes files of the working folder for a move (a switch now; discard, restore, merge, cherry-pick
//! and a worktree's removal later). libgit2's checkout is not used: it writes through a hard link, stops halfway on a
//! file another program holds, and does not know the converter, the attribute reader or the ignore reader of this engine.
//!
//! **One way in.** [`worktree_guard::prove_move`](super::worktree_guard::prove_move) runs every check (staged and
//! unmerged entries, submodules, conversion rules, capitals, what is on the disk, what can be replaced) and returns a
//! [`Token`]. [`apply`] takes only that token; nothing else in this crate writes a working file for a move.
//!
//! **Each file:** a regular file or an executable is written in place, as Git writes it: the converted content is made
//! first (a failure there changes nothing), the target is looked at once more (the kind, the size and the time of the
//! proof), the old file is removed, the new one is created at its own name with `create_new` (a file somebody made in
//! between is never replaced) and written, and its stat is taken from the open handle. A hard link keeps its other name's
//! content, because the old name is removed, not written into. A link is made under a temporary name first, because not every
//! account may make one on Windows; then the old file is removed, and the link takes the name only while it is free. A
//! parent that is a link or a junction is never followed: each worker looks at the folders above its files again at least
//! every 16 files and at each look at the working folder's root.
//!
//! **When one file fails,** the move goes on, as Git's does, and the file is named in a notice; a file that changed
//! between the proof and the write is kept as it is and named too. Only what really stops the move (a full disk, a file
//! whose content is damaged in the repository) leaves the move halfway; the paths it meant to write are then in a record
//! (`sgd-written` in the Git folder), so that the same move, tried again, accepts the files that already hold the target's
//! content.

use super::held_files::HeldFiles;
use super::index_txn::Settings;
use super::path_removal::reason;
use super::path_rules;
use crate::lfs::leaving::{self, State};
use crate::lfs::pointer;
use crate::lfs::smudge::Source;
use crate::lfs::store::Reading;
use crate::links::is_link;
use crate::native_patch::convert::{Converter, Plan};
use crate::object_id::Format;
use git2::{Index, IndexEntry, IndexTime, Odb, Oid, Repository};
use std::borrow::Cow;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

pub(super) const GITLINK: u32 = 0o160000;
pub(super) const SYMLINK: u32 = 0o120000;
const TEMP_PREFIX: &str = ".sgd-write-";
const TEMP_SUFFIX: &str = ".tmp";
pub(super) const RECORD: &str = "sgd-written";

/// The record of a stopped switch, while the abort of a merge or another move that may still run has its own.
const SWITCH_ASIDE: &str = "sgd-written-switch";
/// The skip-worktree bit of an index entry's extended flags, and the flag that says extended flags are there.
const SKIP_WORKTREE: u16 = 0x4000;
const EXTENDED: u16 = 0x4000;

/// What the disk had at one path when it was looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Missing,
    File,
    Link,
    Dir,
    /// The name is there (or may be), but it cannot be looked at: unknown, never "not there".
    Unreadable,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Seen {
    pub kind: Kind,
    pub len: u64,
    pub modified: Option<SystemTime>,
    /// The change time and the number of a file or link, which show an edit whose modification time was put back. None
    /// where the look did not learn them (Windows: only an open file tells its change time).
    pub stamp: Option<(i64, u64)>,
}

/// The kind, the size and the modification time. The stamp is asked apart ([`Worker::is_as_seen`]): it also moves without an
/// edit, and then the content decides.
impl PartialEq for Seen {
    fn eq(&self, other: &Seen) -> bool {
        (self.kind, self.len, self.modified) == (other.kind, other.len, other.modified)
    }
}

/// What [`see`] makes of the metadata of `path`: the kind (from the metadata's own attributes), the size and the time.
fn seen_of(meta: &std::fs::Metadata, path: &Path) -> Seen {
    let kind = if is_link(meta) {
        Kind::Link
    } else if meta.is_dir() {
        Kind::Dir
    } else {
        Kind::File
    };
    #[cfg(unix)]
    let stamp = {
        let number = std::os::unix::fs::MetadataExt::ino(meta);
        crate::native_lfs::change_stamp(path, meta)
            .filter(|_| kind != Kind::Dir)
            .and_then(|time| Some((i64::try_from(time).ok()?, number)))
    };
    #[cfg(not(unix))]
    let stamp = {
        let _ = path;
        None
    };
    Seen { kind, len: meta.len(), modified: meta.modified().ok(), stamp }
}

/// The same for a file that is open: it tells its change time (the number stays out, the handle is the file).
#[cfg(windows)]
fn seen_open(file: &std::fs::File, meta: &std::fs::Metadata, path: &Path) -> Seen {
    let seen = seen_of(meta, path);
    let stamp = if seen.kind == Kind::Dir { None } else { crate::native_lfs::change_stamp_of(file) };
    Seen { stamp: stamp.and_then(|time| Some((i64::try_from(time).ok()?, 0))), ..seen }
}

pub(super) const MISSING: Seen = Seen { kind: Kind::Missing, len: 0, modified: None, stamp: None };

/// [`see`], and the metadata it was made from (None unless something is there that could be looked at).
pub(super) fn see_with_metadata(path: &Path) -> (Seen, Option<std::fs::Metadata>) {
    match std::fs::symlink_metadata(path) {
        Err(error) if crate::not_there::is_absent(&error) => (MISSING, None),
        Err(_) => (Seen { kind: Kind::Unreadable, ..MISSING }, None),
        Ok(meta) => (seen_of(&meta, path), Some(meta)),
    }
}

// --------------------------------------------------------------------------------- one open: look, replace, delete

/// A digest of a file's bytes, or of a link's target, read in pieces.
pub(super) fn digest(path: &Path, kind: Kind) -> std::io::Result<u64> {
    use std::hash::Hasher;
    use std::io::Read;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    if kind == Kind::Link {
        hasher.write(std::fs::read_link(path)?.as_os_str().as_encoded_bytes());
        return Ok(hasher.finish());
    }
    let mut file = crate::plain_file::open(path)?;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hasher.finish()),
            count => hasher.write(&buffer[..count]),
        }
    }
}

/// What one look at a path found: what is there, the metadata it was made from, and whether it could be removed now.
pub(super) struct Looked {
    pub seen: Seen,
    pub meta: Option<std::fs::Metadata>,
    pub replace: Replace,
    /// The look's own handle, with which the file can be deleted ([`look_to_keep`]).
    pub file: Option<std::fs::File>,
}

/// [`can_replace`]'s answer as the look's own open gave it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Replace {
    /// The look's open asked for delete access and got it: the file can be removed now.
    Can,
    /// Another program holds it open without delete sharing.
    #[cfg_attr(not(windows), allow(dead_code))]
    Held,
    /// The look did not answer it (rights, a folder, a system without delete access to ask): [`can_replace`] asks.
    Ask,
}

#[cfg(windows)]
const DELETE: u32 = 0x0001_0000;
#[cfg(windows)]
const READ_ATTRIBUTES: u32 = 0x80;
#[cfg(windows)]
const WRITE_ATTRIBUTES: u32 = 0x100;

/// Opens `path` itself (a link or junction as the link, a folder as a folder) with delete access and `access`, sharing
/// everything: what `can_replace` opens, plus what the caller reads or sets on the handle.
#[cfg(windows)]
fn open_for_delete(path: &Path, access: u32) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    if let Some(error) = injected("open") {
        return Err(error);
    }
    std::fs::OpenOptions::new()
        .access_mode(DELETE | access)
        .share_mode(7)
        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
        .open(path)
}

/// The proof's look: [`see`], the metadata for the stat check, and [`can_replace`]'s answer, from one open with delete
/// access (Windows; elsewhere [`see_with_metadata`], and a held file is no obstacle). The open is the one `can_replace`
/// makes, so its answers are the same: refused for sharing (32, 33), the file is held, and the look is taken as [`see`]
/// takes it (an open without access, which no sharing refuses); refused for anything else (rights: 5), the look and
/// the replace check are made as before, by [`see`] and later by `can_replace`. Only where the move removes or
/// replaces something (`replacing`) is delete access asked for: elsewhere the look is [`see`]'s, which never stands in
/// the way of another program's open.
pub(super) fn look_once(path: &Path, replacing: bool) -> Looked {
    Looked { file: None, ..look_to_keep(path, replacing, false) }
}

/// [`look_once`], which hands out the handle of a file or link that can be removed now, when it is to be kept (`keeps`).
pub(super) fn look_to_keep(path: &Path, replacing: bool, keeps: bool) -> Looked {
    if !replacing {
        return Looked { seen: see(path), meta: None, replace: Replace::Ask, file: None };
    }
    #[cfg(windows)]
    {
        let file_like = |seen: &Seen| matches!(seen.kind, Kind::File | Kind::Link);
        // (a kept handle is the one that deletes, and may have to take a mark off the file before: see `delete_held`. Where
        // the rights do not give that, the look is as before)
        let to_keep = if keeps { open_for_delete(path, READ_ATTRIBUTES | WRITE_ATTRIBUTES).ok() } else { None };
        let is_kept = to_keep.is_some();
        match to_keep.map_or_else(|| open_for_delete(path, READ_ATTRIBUTES), Ok) {
            Ok(file) => {
                if let Ok(meta) = file.metadata() {
                    let seen = seen_open(&file, &meta, path);
                    let can = file_like(&seen);
                    let replace = if can { Replace::Can } else { Replace::Ask };
                    return Looked { seen, meta: Some(meta), replace, file: (is_kept && can).then_some(file) };
                }
            }
            Err(error) if crate::not_there::is_absent(&error) => {
                return Looked { seen: MISSING, meta: None, replace: Replace::Ask, file: None };
            }
            Err(error) if matches!(error.raw_os_error(), Some(32 | 33)) => {
                let (seen, meta) = see_with_metadata(path);
                let replace = if file_like(&seen) { Replace::Held } else { Replace::Ask };
                return Looked { seen, meta, replace, file: None };
            }
            Err(_) => {}
        }
        // the calls of before: the look, the stat check's own look and `can_replace`
        Looked { seen: see(path), meta: None, replace: Replace::Ask, file: None }
    }
    #[cfg(not(windows))]
    {
        let _ = keeps;
        let (seen, meta) = see_with_metadata(path);
        Looked { seen, meta, replace: Replace::Can, file: None }
    }
}

/// The writer's second look, on a handle that can delete what it finds (Windows): the look and the delete are then
/// made on one file, which cannot be exchanged in between. Without such a handle (refused, or another system) the
/// look is [`see_with_metadata`]'s and the delete goes by name, as before.
pub(super) fn second_look(path: &Path) -> (Seen, Option<std::fs::Metadata>, Option<std::fs::File>) {
    #[cfg(windows)]
    {
        match open_for_delete(path, READ_ATTRIBUTES | WRITE_ATTRIBUTES) {
            Ok(file) => {
                if let Ok(meta) = file.metadata() {
                    return (seen_open(&file, &meta, path), Some(meta), Some(file));
                }
            }
            Err(error) if crate::not_there::is_absent(&error) => {
                return (MISSING, None, None);
            }
            Err(_) => {}
        }
    }
    let (seen, meta) = see_with_metadata(path);
    (seen, meta, None)
}

/// Removes the file or link that [`second_look`] found (`held`, when it has a handle) and whose metadata is `meta`.
pub(super) fn delete_seen(
    held: Option<std::fs::File>,
    path: &Path,
    meta: Option<&std::fs::Metadata>,
) -> std::io::Result<()> {
    let readonly = meta.is_some_and(|meta| meta.permissions().readonly());
    #[cfg(windows)]
    if let (Some(held), Some(meta)) = (held, meta) {
        return delete_held(held, path, meta, readonly);
    }
    #[cfg(not(windows))]
    drop(held);
    delete_by_name(path, readonly)
}

/// The delete by name: the read-only bit cleared first, [`remove_old`] (with its short retries), and the bit put back
/// when the file could not be removed (a refusal changes nothing).
fn delete_by_name(path: &Path, readonly: bool) -> std::io::Result<()> {
    if readonly {
        clear_readonly(path);
    }
    let removed = remove_old(path);
    if removed.is_err() && readonly {
        set_readonly(path);
    }
    removed
}

/// The delete on the handle the look was made on, so what goes is what was looked at: the name goes at once (POSIX
/// semantics), and a read-only file goes without its bit being changed. Each later step is taken only when the one
/// before was not offered (an information class or flag this system or file system does not know: older Windows 10,
/// FAT, exFAT, some network file systems): the bit cleared on this handle and the POSIX delete; the classic delete;
/// and last, with the bit put back and the handle closed, the delete by name as before. Any other answer (rights,
/// sharing, a file mapped as a program) is the refusal, as a delete by name would give it, with the bit put back.
#[cfg(windows)]
fn delete_held(held: std::fs::File, path: &Path, meta: &std::fs::Metadata, readonly: bool) -> std::io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FileBasicInfo, FileDispositionInfo, FileDispositionInfoEx, SetFileInformationByHandle,
    };
    const EX_DELETE: u32 = 0x1;
    const EX_POSIX_SEMANTICS: u32 = 0x2;
    const EX_IGNORE_READONLY_ATTRIBUTE: u32 = 0x10;
    const READONLY: u32 = 0x1;
    const NORMAL: u32 = 0x80;
    // the attributes a program may set (FILE_ATTRIBUTE_VALID_SET_FLAGS): not the folder, link or compression bits
    const SETTABLE: u32 = 0x31a7;
    let handle = held.as_raw_handle();
    let set = |step: &str, class: i32, data: *const std::ffi::c_void, size: usize| -> std::io::Result<()> {
        if let Some(error) = injected(step) {
            return Err(error);
        }
        // SAFETY: an open handle; `data` points at `size` bytes of the class's structure, alive for the call.
        if unsafe { SetFileInformationByHandle(handle, class, data, size as u32) } != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    };
    let dispose_ex = |step: &str, flags: u32| set(step, FileDispositionInfoEx, (&raw const flags).cast(), 4);
    let attributes = meta.file_attributes() & SETTABLE;
    let set_attributes = |step: &str, attributes: u32| {
        let info = FILE_BASIC_INFO {
            CreationTime: 0,
            LastAccessTime: 0,
            LastWriteTime: 0,
            ChangeTime: 0,
            FileAttributes: if attributes == 0 { NORMAL } else { attributes },
        };
        set(step, FileBasicInfo, (&raw const info).cast(), std::mem::size_of::<FILE_BASIC_INFO>())
    };
    // 1. the POSIX delete that ignores the read-only bit (Windows 10 1809 and later, NTFS)
    match dispose_ex("dispose-ex-readonly", EX_DELETE | EX_POSIX_SEMANTICS | EX_IGNORE_READONLY_ATTRIBUTE) {
        Ok(()) => return Ok(()),
        Err(error) if !not_offered(&error) => return Err(error),
        Err(_) => {}
    }
    // 2. the read-only bit cleared on this handle; put back whenever no delete follows
    if readonly {
        set_attributes("clear-readonly", attributes & !READONLY)?;
    }
    let put_back = || {
        if readonly {
            let _ = set_attributes("restore-readonly", attributes);
        }
    };
    // 3. the POSIX delete
    match dispose_ex("dispose-ex", EX_DELETE | EX_POSIX_SEMANTICS) {
        Ok(()) => return Ok(()),
        Err(error) if !not_offered(&error) => {
            put_back();
            return Err(error);
        }
        Err(_) => {}
    }
    // 4. the classic delete (the name goes when the handle closes)
    let classic: u8 = 1;
    match set("dispose", FileDispositionInfo, (&raw const classic).cast(), 1) {
        Ok(()) => return Ok(()),
        Err(error) if !not_offered(&error) => {
            put_back();
            return Err(error);
        }
        Err(_) => {}
    }
    // 5. no delete is offered on a handle here: the bit as it was, the handle closed, the delete by name as before
    put_back();
    drop(held);
    delete_by_name(path, readonly)
}

/// Whether `error` says a file information class or flag is not offered here (STATUS_INVALID_PARAMETER,
/// STATUS_NOT_SUPPORTED, STATUS_NOT_IMPLEMENTED and STATUS_INVALID_DEVICE_REQUEST), rather than refused.
#[cfg(windows)]
fn not_offered(error: &std::io::Error) -> bool {
    matches!(error.raw_os_error(), Some(87 | 50 | 1))
}

#[cfg(windows)]
fn set_readonly(path: &Path) {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        let mut permissions = meta.permissions();
        permissions.set_readonly(true);
        let _ = std::fs::set_permissions(path, permissions);
    }
}

#[cfg(not(windows))]
fn set_readonly(_: &Path) {}

#[cfg(test)]
thread_local! {
    /// Tests: the steps of the open and the delete that fail on this thread, and the system error they answer.
    static FAIL_STEPS: std::cell::RefCell<Vec<(&'static str, i32)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// Tests: the steps taken on this thread (see [`steps_taken`]).
    static STEPS_TAKEN: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Tests: `step` answers `code` on this thread from now on (`None`: no step fails any more).
#[cfg(test)]
#[cfg_attr(not(windows), allow(dead_code))]
fn fail_step(step: Option<(&'static str, i32)>) {
    FAIL_STEPS.with(|steps| match step {
        Some(step) => steps.borrow_mut().push(step),
        None => steps.borrow_mut().clear(),
    });
}

/// Tests: the steps taken on this thread since the last call (each step of the open and the delete is recorded).
#[cfg(test)]
#[cfg_attr(not(windows), allow(dead_code))]
fn steps_taken() -> Vec<String> {
    STEPS_TAKEN.with(|taken| std::mem::take(&mut *taken.borrow_mut()))
}

/// The error a test made `step` answer (and, in tests, the step recorded as taken).
#[inline]
fn injected(step: &str) -> Option<std::io::Error> {
    #[cfg(test)]
    {
        STEPS_TAKEN.with(|taken| taken.borrow_mut().push(step.to_string()));
        FAIL_STEPS.with(|steps| {
            steps
                .borrow()
                .iter()
                .find(|(name, _)| *name == step)
                .map(|(_, code)| std::io::Error::from_raw_os_error(*code))
        })
    }
    #[cfg(not(test))]
    {
        let _ = step;
        None
    }
}

/// Removes the file or link at `path` that is to be replaced. On Windows a file another program holds open with delete
/// sharing stays "delete pending" for a while, and a link to a folder is removed as a folder: tried for a short time,
/// as Git's own unlink does.
fn remove_old(path: &Path) -> std::io::Result<()> {
    let started = std::time::Instant::now();
    loop {
        let result = match injected("remove-name") {
            Some(error) => Err(error),
            None => std::fs::remove_file(path),
        };
        // a link to a folder is removed with remove_dir
        #[cfg(windows)]
        let result = result.or_else(|error| std::fs::remove_dir(path).map_err(|_| error));
        match result {
            Ok(()) => return Ok(()),
            Err(error) if crate::not_there::is_missing(&error) => return Ok(()),
            Err(error) if retryable(&error) && started.elapsed() < REPLACE_RETRY => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(error) => return Err(error),
        }
    }
}

/// Whether creating `path` failed with `error` because something has that name. Windows answers "access denied", not
/// "exists", where a folder, a folder link or a junction has it, so then the name itself is looked at (no link is
/// followed).
fn taken(error: &std::io::Error, path: &Path) -> bool {
    error.kind() == std::io::ErrorKind::AlreadyExists
        || (error.kind() == std::io::ErrorKind::PermissionDenied && std::fs::symlink_metadata(path).is_ok())
}

/// Creates the file at `path` after the old one was removed. On Windows the name of a file that is delete pending
/// answers "access denied" for a moment; that is retried for a short time, and then reported by name. With
/// `nothing_deleted` (a first checkout) a name that is there is not waited for.
fn create_after_delete(
    path: &Path,
    options: &std::fs::OpenOptions,
    nothing_deleted: bool,
) -> std::io::Result<std::fs::File> {
    let started = std::time::Instant::now();
    loop {
        match super::lock_file::create_exclusive_with(path, |path| options.open(path)) {
            Err(error) if nothing_deleted && taken(&error, path) => return Err(error),
            Err(error) if retryable(&error) && started.elapsed() < REPLACE_RETRY => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            other => return other,
        }
    }
}

/// How long a delete or a create that the system refuses for a moment is tried again.
const REPLACE_RETRY: std::time::Duration = std::time::Duration::from_millis(300);

/// A refusal that may go away (Windows: access denied while a file is delete pending, a sharing or lock violation).
fn retryable(error: &std::io::Error) -> bool {
    cfg!(windows)
        && (error.kind() == std::io::ErrorKind::PermissionDenied || matches!(error.raw_os_error(), Some(5 | 32 | 33)))
}

pub(super) fn see(path: &Path) -> Seen {
    see_with_metadata(path).0
}

/// An index entry as the proof saw it: if it is the same under the lock, the proof still holds.
pub(super) type Print = (Oid, u32, u16, u16, i32, u32, u32);

pub(super) fn print_of(entry: &IndexEntry) -> Print {
    (
        entry.id,
        entry.mode,
        entry.flags,
        entry.flags_extended,
        entry.mtime.seconds(),
        entry.mtime.nanoseconds(),
        entry.file_size,
    )
}

/// One path the move changes, and what is known about it.
pub(super) struct Job {
    pub path: String,
    pub old: Option<(Oid, u32)>,
    pub new: Option<(Oid, u32)>,
    pub seen: Seen,
    /// How the target's content is written (a regular file).
    pub plan: Option<Plan>,
    /// The size of the blob the target brings (0 for a removal).
    pub size: u64,
    /// An earlier attempt already wrote it: nothing to write, the index entry is made from the file.
    pub already: bool,
    /// Git LFS: the content comes from this object, and the blob is its pointer.
    pub lfs: Option<Source>,
}

pub(super) struct Prepared {
    pub workdir: PathBuf,
    pub git_dir: PathBuf,
    pub objects: super::Objects,
    pub settings: Settings,
    pub converter: Converter,
    pub jobs: Vec<Job>,
    pub prints: Vec<(String, Option<Print>)>,
    /// What an earlier stopped move may have left (see [`record_temps`]): hidden from the comparison, swept when the move
    /// goes ahead.
    pub stale_temps: Vec<String>,
    /// What the caller was doing, as [`Wording::during`](super::worktree_guard::Wording::during) words it.
    pub during: &'static str,
    /// What the system calls the working folder when the proof was made (its volume and file id): a plain folder that is
    /// renamed into its name has the same canonical path and another id. None where it could not be read.
    pub root_identity: Option<String>,
    /// The first checkout of a clone: the folder held nothing but `.git` when the proof was made. Nothing is ever removed
    /// or replaced then, so no path is looked at again before it is made (the system's exclusive create answers whether
    /// something is there); no record is kept, since there is no second try; and the index entries, the files that
    /// failed and the names the disk cannot hold beside another go back to the caller (see [`Applied`]).
    pub first_checkout: bool,
    /// Heard while the content of a Git LFS file is written, which may take minutes. Other files are written to the end.
    pub cancel: crate::Cancel,
    /// The index in memory stays as it is (see [`Token::without_the_index`]).
    pub leaves_the_index: bool,
    /// What the proof has to tell the person about files that the move leaves alone.
    pub notices: Vec<String>,
    /// The operation's name, for the record.
    pub operation: String,
    /// A move that can be told by its record when it stops halfway (see [`Token::of_switch`], [`Token::of_stash`]).
    pub told: Told,
    /// A switch in a sparse checkout: the entries that it changes without a file on the disk, with what each becomes. The
    /// record names them, because only the index can tell of them.
    pub outside: Vec<(String, Option<(Oid, u32)>)>,
    /// Files that the stopped switch before this one had written and the person has changed since: they stay, and the
    /// entry is the target's.
    pub edited: HashSet<String>,
    /// The folders that the removals leave empty stay (see [`Token::keeping_emptied_folders`]).
    pub keeps_emptied_folders: bool,
    /// See [`Token::knowing`].
    pub digests: HashMap<String, u64>,
    /// The old files that are still open from the proof's look, to be deleted through it.
    pub held: std::sync::Arc<HeldFiles>,
}

impl Prepared {
    /// What a file that was not written looks like afterwards, for the end of a notice. A first checkout that fails has
    /// no index, so there is nothing to say.
    fn shows(&self) -> &'static str {
        if self.first_checkout { "" } else { "; it shows as changed" }
    }

    /// The working folder is still the one the proof saw.
    fn root_holds(&self) -> bool {
        self.root_identity.is_none() || super::lock_owner::file_identity(&self.workdir) == self.root_identity
    }
}

/// The proof of a move: only [`worktree_guard::prove_move`](super::worktree_guard::prove_move) makes one.
pub struct Token(pub(super) Prepared);

impl Token {
    /// The move is a switch to the branch `name`: a move that stops halfway can then be told by its record.
    pub(crate) fn of_switch(mut self, name: &str) -> Self {
        self.0.told = Told::Switch(name.to_string());
        self
    }

    /// What the switch does to the index alone ([`Prepared::outside`]).
    pub(crate) fn with_outside(mut self, outside: Vec<(String, Option<(Oid, u32)>)>) -> Self {
        self.0.outside = outside;
        self
    }

    /// The move takes back what a stopped switch wrote.
    pub(crate) fn of_way_back(mut self) -> Self {
        self.0.told = Told::Back;
        self
    }

    /// The folders that the move's removals leave empty stay, as with `git clean -f -- <files>`.
    pub(crate) fn keeping_emptied_folders(mut self) -> Self {
        self.0.keeps_emptied_folders = true;
        self
    }

    /// The [`digest`]s of files that were written so shortly before the proof that a second write may leave the same size and
    /// times: the second look reads them. (Work that is thrown away on purpose is worth it.)
    pub(super) fn knowing(mut self, digests: HashMap<String, u64>) -> Self {
        self.0.digests = digests;
        self
    }

    /// The move also deletes these files, which [`look_once`] saw so and whose content is nowhere else: the person was told.
    /// Each goes only while it is what was seen, by its size and its times. `nothing` is an id that no object has: there is
    /// no content to compare with, so a file with another change time stays.
    pub(super) fn deleting(mut self, files: Vec<(String, Seen)>, nothing: Oid) -> Self {
        self.0.jobs.extend(files.into_iter().map(|(path, seen)| Job {
            path,
            old: Some((nothing, 0o100_644)),
            new: None,
            seen,
            plan: None,
            size: 0,
            already: false,
            lfs: None,
        }));
        self
    }

    /// The move takes out of the folder what the new stash `id` holds.
    pub(crate) fn of_stash(mut self, id: Oid) -> Self {
        self.0.told = Told::Stash(id);
        self
    }

    /// What the proof has to tell the person already. [`Applied::notices`] begins with it.
    pub(crate) fn notices(&self) -> &[String] {
        &self.0.notices
    }

    /// Whether the index under the lock is what the proof saw, for every path of the move (nothing was staged or
    /// committed in between).
    pub fn still_valid(&self, index: &Index) -> bool {
        if index.has_conflicts() {
            return false;
        }
        self.0.prints.iter().all(|(path, print)| {
            super::checkout_guards::exact_entry(index, path).map(|entry| print_of(&entry)) == *print
        })
    }

    /// Whether the move has files whose writing a Cancel stops.
    pub(crate) fn can_cancel(&self) -> bool {
        self.0.jobs.iter().any(|job| job.lfs.is_some())
    }

    /// From here on a Cancel does not stop the writing.
    pub(crate) fn hears_no_cancel(&mut self) {
        self.0.cancel = crate::Cancel::new();
    }

    /// The paths the move writes or removes.
    pub fn paths(&self) -> Vec<&str> {
        self.0.jobs.iter().map(|job| job.path.as_str()).collect()
    }

    /// The paths that the proof saw on the disk as a file or a link.
    pub(crate) fn those_seen(&self) -> HashSet<&[u8]> {
        let seen = self.0.jobs.iter().filter(|job| matches!(job.seen.kind, Kind::File | Kind::Link));
        seen.map(|job| job.path.as_bytes()).collect()
    }

    /// How many they are.
    pub(crate) fn files_seen(&self) -> usize {
        self.0.jobs.iter().filter(|job| matches!(job.seen.kind, Kind::File | Kind::Link)).count()
    }

    /// The move leaves the index in memory as it is. Its entries are of no use when a worktree is removed, whose index goes with
    /// its registration (taking 20,000 of them out one by one is work for nothing), nor for files that stay untracked.
    pub(crate) fn without_the_index(mut self) -> Token {
        self.0.leaves_the_index = true;
        self
    }
}

/// Why a move stopped halfway, with what is known.
#[derive(Debug)]
pub struct Stopped {
    pub notices: Vec<String>,
    pub cause: String,
    /// Whether any file was changed before it stopped.
    pub changed: bool,
    /// The paths this move created itself before it stopped (see [`Applied::created`]).
    pub created: Vec<PathBuf>,
    /// The folders this move made itself before it stopped (see [`Applied::created_folders`]).
    pub created_folders: Vec<PathBuf>,
    /// The person's Cancel stopped it.
    pub cancelled: bool,
    /// The disk is full: once there is room, the same move goes on.
    pub disk_full: bool,
    /// The content of a file is damaged in the repository: a move without that file goes on.
    pub unreadable: bool,
    /// The entries of the files that were written whole before it stopped.
    pub written: Box<[IndexEntry]>,
}

impl Stopped {
    /// The error of a move that changed nothing: that it was cancelled, or `otherwise`.
    pub(crate) fn unchanged(&self, otherwise: anyhow::Error) -> anyhow::Error {
        if self.cancelled { crate::Cancelled.into() } else { otherwise }
    }
}

/// What the writer knows of the bytes of a file it wrote, without reading it again. It says nothing unless one of these
/// is sure: a new way of writing is not taken for one of them by mistake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrittenAs {
    /// The blob's bytes as they are.
    TheBlob,
    /// The blob's bytes with a CR before every LF.
    WithCrs,
}

fn written_as(content: &[u8], is_the_blobs_own: bool, blob: &[u8], plan: Plan) -> Option<WrittenAs> {
    if is_the_blobs_own {
        return Some(WrittenAs::TheBlob);
    }
    // (line ends are all that was done, and each LF got a CR: none had one before)
    (!plan.ident && content.len() == blob.len() + blob.iter().filter(|byte| **byte == b'\n').count())
        .then_some(WrittenAs::WithCrs)
}

/// What a finished move reports.
#[derive(Debug, Default)]
pub struct Applied {
    /// Files that could not be handled and were left as they are or as the old branch had them.
    pub notices: Vec<String>,
    /// The paths of the files this move wrote and stat-ed itself, whose entries carry that stat. Give them to
    /// [`IndexTxn::mark_fresh`](super::index_txn::IndexTxn::mark_fresh) before the commit: else the write of the index
    /// reads them again, and a file written with converted line ends gets size 0, which Git's index does not show (test
    /// `the_files_a_switch_wrote_keep_their_size_in_the_index_like_git_does`).
    pub written: Vec<Vec<u8>>,
    /// One for each path of `written`, in its order: what its bytes are, where that is known without reading it.
    pub written_as: Vec<Option<WrittenAs>>,
    /// The files, links and submodule folders this move created itself, in no particular order: a path is here only when
    /// the writer's own create (`create_new`, `create_dir`, or the rename of its temporary link) made it. A path whose
    /// create found a file somebody else had made in between is not, so a take-back that removes these removes only what
    /// this move made.
    pub created: Vec<PathBuf>,
    /// The folders above those paths that this move made itself (`create_dir` answered yes), in no particular order.
    pub created_folders: Vec<PathBuf>,
    /// A first checkout only: the index entries of every path, which are not in the index yet.
    pub entries: Vec<IndexEntry>,
    /// A first checkout only: the files that could not be written, each with the reason (not in `notices`).
    pub failed: Vec<String>,
    /// A first checkout only: the paths the disk cannot hold beside another that differs only in capitals (not in
    /// `notices`).
    pub clashed: Vec<String>,
}

/// What the workers of one move created themselves (shared by all of them).
#[derive(Default)]
struct Made {
    files: Vec<PathBuf>,
    folders: Vec<PathBuf>,
    /// For [`MadeList`] only: the files and links as this move left them.
    left: Option<Vec<(PathBuf, Stat)>>,
}

impl Made {
    fn file(made: &Mutex<Made>, path: &Path) {
        made.lock().unwrap_or_else(std::sync::PoisonError::into_inner).files.push(path.to_path_buf());
    }

    fn folder(made: &Mutex<Made>, path: &Path) {
        made.lock().unwrap_or_else(std::sync::PoisonError::into_inner).folders.push(path.to_path_buf());
    }

    /// The file at `path` that this move made is gone again: one that is there from now on is somebody else's.
    fn undone(made: &Mutex<Made>, path: &Path) {
        made.lock().unwrap_or_else(std::sync::PoisonError::into_inner).files.retain(|file| file != path);
    }

    /// Removes the folders this move made that hold nothing, the deepest first. For the end of a move in which a file
    /// could not be written, when no worker needs a folder any more.
    fn remove_empty_folders(made: &Mutex<Made>) {
        let mut made = made.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        made.folders.sort_unstable_by_key(|folder| std::cmp::Reverse(folder.as_os_str().len()));
        // (a folder with something in it is not removed, and never one through a link)
        made.folders.retain(|folder| see(folder).kind != Kind::Dir || std::fs::remove_dir(folder).is_err());
    }

    /// The file or link at `path` is finished, or given up half-way: `meta` is what it is now.
    fn left(made: &Mutex<Made>, path: &Path, meta: &std::fs::Metadata) {
        if let Some(left) = &mut made.lock().unwrap_or_else(std::sync::PoisonError::into_inner).left {
            left.push((path.to_path_buf(), stat_of(meta)));
        }
    }

    fn take(made: &Mutex<Made>) -> Made {
        let mut made = made.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if made.left.is_some() {
            // (somebody else reads the list too)
            return Made { files: made.files.clone(), folders: made.folders.clone(), left: None };
        }
        std::mem::take(&mut *made)
    }
}

/// What a move created, for a caller that takes it back when a later step fails ([`apply_recording`]). It is filled while
/// the move runs, so it is right after a panic too.
pub(crate) struct MadeList(Mutex<Made>);

impl Default for MadeList {
    fn default() -> MadeList {
        MadeList(Mutex::new(Made { left: Some(Vec::new()), ..Made::default() }))
    }
}

/// A file or link that a move made, and what it was like when the move was done with it. (Not known when the move ended
/// without a word in the middle of it.)
pub(crate) struct MadeFile {
    pub path: PathBuf,
    left: Option<Stat>,
}

impl MadeFile {
    /// The file is still the one the move made, and nobody has written to it since: its size, its times and, where the
    /// system tells it with them, its identity are the same.
    pub(crate) fn is_untouched(&self) -> bool {
        self.left.is_some() && std::fs::symlink_metadata(&self.path).ok().map(|meta| stat_of(&meta)) == self.left
    }
}

impl MadeList {
    /// The files and links, and the folders above them that the move made.
    pub(crate) fn into_parts(self) -> (Vec<MadeFile>, Vec<PathBuf>) {
        let Made { files, folders, left } = self.0.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut left: HashMap<PathBuf, Stat> = left.unwrap_or_default().into_iter().collect();
        let file = |path: PathBuf| MadeFile { left: left.remove(&path), path };
        (files.into_iter().map(file).collect(), folders)
    }
}

// ----------------------------------------------------------------------------------------------- small helpers

/// Whether `error` means the disk (or a quota) is full: the one failure that stops a move.
pub(super) fn disk_full(error: &std::io::Error) -> bool {
    matches!(error.raw_os_error(), Some(112 | 39 | 28 | 122)) || error.kind() == std::io::ErrorKind::StorageFull
}

#[cfg(not(unix))]
fn time_parts(time: std::io::Result<SystemTime>) -> (i32, u32) {
    time.ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs() as i32, d.subsec_nanos()))
}

/// The fields of a stat that an index entry keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stat {
    pub ctime: (i32, u32),
    pub mtime: (i32, u32),
    pub dev: u32,
    pub ino: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u32,
}

impl Stat {
    /// Gives `entry` these stat data.
    pub(super) fn fill(&self, entry: &mut IndexEntry) {
        entry.ctime = IndexTime::new(self.ctime.0, self.ctime.1);
        entry.mtime = IndexTime::new(self.mtime.0, self.mtime.1);
        (entry.dev, entry.ino, entry.uid, entry.gid) = (self.dev, self.ino, self.uid, self.gid);
        entry.file_size = self.size;
    }
}

pub(super) fn stat_of(meta: &std::fs::Metadata) -> Stat {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Stat {
            ctime: (meta.ctime() as i32, meta.ctime_nsec() as u32),
            mtime: (meta.mtime() as i32, meta.mtime_nsec() as u32),
            dev: meta.dev() as u32,
            ino: meta.ino() as u32,
            uid: meta.uid(),
            gid: meta.gid(),
            size: super::size_in_the_index(meta.len()),
        }
    }
    #[cfg(not(unix))]
    {
        Stat {
            ctime: time_parts(meta.created()),
            mtime: time_parts(meta.modified()),
            dev: 0,
            ino: 0,
            uid: 0,
            gid: 0,
            size: super::size_in_the_index(meta.len()),
        }
    }
}

fn entry_from(path: &str, mode: u32, id: Oid, stat: Option<&Stat>) -> IndexEntry {
    let zero = Stat { ctime: (0, 0), mtime: (0, 0), dev: 0, ino: 0, uid: 0, gid: 0, size: 0 };
    let stat = stat.unwrap_or(&zero);
    IndexEntry {
        ctime: IndexTime::new(stat.ctime.0, stat.ctime.1),
        mtime: IndexTime::new(stat.mtime.0, stat.mtime.1),
        dev: stat.dev,
        ino: stat.ino,
        mode,
        uid: stat.uid,
        gid: stat.gid,
        file_size: stat.size,
        id,
        flags: 0,
        flags_extended: 0,
        path: path.as_bytes().to_vec(),
    }
}

#[cfg(windows)]
pub(super) fn clear_readonly(path: &Path) {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        let mut permissions = meta.permissions();
        if permissions.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            let _ = std::fs::set_permissions(path, permissions);
        }
    }
}

#[cfg(not(windows))]
pub(super) fn clear_readonly(_: &Path) {}

/// What `can_replace` says when another program holds the file open: the one answer that is not a refusal of rights.
pub(super) const HELD_OPEN: &str = "another program holds it open";

/// Whether the file at `path` can be removed or replaced now. On Windows that is opening it with delete access, which
/// fails while another program holds it open without sharing delete. Elsewhere a held file is no obstacle.
pub(super) fn can_replace(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const DELETE: u32 = 0x0001_0000;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        // a link to a folder can only be opened as a directory
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        match std::fs::OpenOptions::new()
            .access_mode(DELETE)
            .share_mode(7)
            .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
            .open(path)
        {
            Ok(_) => Ok(()),
            Err(error) if matches!(error.raw_os_error(), Some(32 | 33)) => Err(HELD_OPEN.to_string()),
            // a read-only file is made writable just before it is replaced
            Err(error)
                if error.raw_os_error() == Some(5)
                    && std::fs::symlink_metadata(path).is_ok_and(|m| m.permissions().readonly()) =>
            {
                Ok(())
            }
            Err(error) if crate::not_there::is_missing(&error) => Ok(()),
            // `CreateFile` also asks for SYNCHRONIZE and FILE_READ_ATTRIBUTES, which a file whose reading is denied
            // denies (GENERIC_READ includes them), though deleting it needs DELETE alone: the same question is put
            // to the system as a delete puts it
            Err(error) if error.raw_os_error() == Some(5) => match open_for_delete_only(path) {
                Some(Ok(())) => Ok(()),
                Some(Err(HELD)) => Err(HELD_OPEN.to_string()),
                Some(Err(_)) | None => Err(reason(&error)),
            },
            Err(error) => Err(reason(&error)),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(())
    }
}

/// Opens `path` with DELETE access alone (no SYNCHRONIZE, no FILE_READ_ATTRIBUTES), without following a link, as the
/// system's own delete does. `Some(Ok)` it could be deleted now, `Some(Err(HELD))` another program holds it open,
/// `Some(Err(DENIED))` the rights say no, `None` the question could not be put (a name that is not a plain path).
#[cfg(windows)]
const HELD: u32 = 0xC000_0043;
#[cfg(windows)]
fn open_for_delete_only(path: &Path) -> Option<Result<(), u32>> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum: u16,
        buffer: *mut u16,
    }
    #[repr(C)]
    struct ObjectAttributes {
        length: u32,
        root: *mut c_void,
        name: *mut UnicodeString,
        attributes: u32,
        descriptor: *mut c_void,
        quality: *mut c_void,
    }
    #[repr(C)]
    struct IoStatus {
        status: isize,
        information: usize,
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtOpenFile(
            handle: *mut *mut c_void,
            access: u32,
            attributes: *mut ObjectAttributes,
            status: *mut IoStatus,
            share: u32,
            options: u32,
        ) -> i32;
        fn NtClose(handle: *mut c_void) -> i32;
    }
    const DELETE: u32 = 0x0001_0000;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const CASE_INSENSITIVE: u32 = 0x40;
    let full = std::path::absolute(path).ok()?;
    let text = full.to_str()?;
    if text.starts_with("\\\\") {
        return None;
    }
    let mut wide: Vec<u16> = std::ffi::OsString::from(format!("\\??\\{text}")).encode_wide().collect();
    let bytes = u16::try_from(wide.len() * 2).ok()?;
    let mut name = UnicodeString { length: bytes, maximum: bytes, buffer: wide.as_mut_ptr() };
    let mut attributes = ObjectAttributes {
        length: std::mem::size_of::<ObjectAttributes>() as u32,
        root: std::ptr::null_mut(),
        name: &mut name,
        attributes: CASE_INSENSITIVE,
        descriptor: std::ptr::null_mut(),
        quality: std::ptr::null_mut(),
    };
    let mut status = IoStatus { status: 0, information: 0 };
    let mut handle: *mut c_void = std::ptr::null_mut();
    // SAFETY: every pointer is to a live local; the handle, if one is returned, is closed before returning.
    let answer = unsafe { NtOpenFile(&mut handle, DELETE, &mut attributes, &mut status, 7, OPEN_REPARSE_POINT) };
    if answer >= 0 {
        // SAFETY: `handle` was just returned by `NtOpenFile`.
        unsafe { NtClose(handle) };
        return Some(Ok(()));
    }
    Some(Err(answer as u32))
}

// ------------------------------------------------------------------------------------- temporary files, dead owners

/// The name of the temporary file process `pid` makes for `path` (a path of the move): a function of both, so that the
/// record of a move (which lists the paths and the process) names every temporary file the move may have left.
#[doc(hidden)]
pub fn temp_name_for(pid: u32, path: &str) -> String {
    // FNV-1a over the path's bytes
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in path.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    format!("{TEMP_PREFIX}{pid}-{hash:016x}{TEMP_SUFFIX}")
}

/// The temporary files an earlier, stopped move may have left, from its record: for each path the record lists, the
/// file `temp_name_for(<the record's process>, path)` in that path's folder (paths relative to the checkout, with `/`).
/// Only these exact names are ever swept, and only by [`remove_stale_temps`], once the move is going ahead.
pub(super) fn record_temps(git_dir: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(git_dir.join(RECORD)) else { return Vec::new() };
    let mut lines = text.lines();
    if lines.next() != Some("sgd-written 1") {
        return Vec::new();
    }
    let Some(pid) = lines.next().and_then(|l| l.strip_prefix("owner ")).and_then(|p| p.trim().parse::<u32>().ok())
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in lines {
        let mut parts = line.splitn(3, ' ');
        let (Some(_), Some(_), Some(path)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let name = temp_name_for(pid, path);
        out.push(match path.rfind('/') {
            Some(at) => format!("{}/{name}", &path[..at]),
            None => name,
        });
    }
    out
}

/// Removes a temporary file or link of ours. On Windows a link to a folder goes as a folder; what it leads to stays.
fn remove_temporary(temporary: &Path) {
    let is_still_a_link = || std::fs::symlink_metadata(temporary).is_ok_and(|meta| is_link(&meta));
    if std::fs::remove_file(temporary).is_err() && is_still_a_link() {
        let _ = std::fs::remove_dir(temporary);
    }
}

/// Removes the temporary files of an earlier move that `names` (from [`record_temps`]) lists, each only when: it is a
/// plain file or a link (which goes itself, and never what it leads to), every folder above it inside the checkout is a plain
/// folder (not a link or a junction), and the index does not track that path. Nothing else is touched.
pub(super) fn remove_stale_temps(workdir: &Path, names: &[String], index: &Index) {
    'names: for name in names {
        if super::checkout_guards::exact_entry(index, name).is_some() {
            continue;
        }
        let mut current = workdir.to_path_buf();
        let parts: Vec<&str> = name.split('/').collect();
        for (at, part) in parts.iter().enumerate() {
            current.push(part);
            let Ok(meta) = std::fs::symlink_metadata(&current) else { continue 'names };
            let last = at + 1 == parts.len();
            if is_link(&meta) {
                if last {
                    remove_temporary(&current);
                }
                continue 'names;
            }
            if last != meta.is_file() || (!last && !meta.is_dir()) {
                continue 'names;
            }
        }
        clear_readonly(&current);
        let _ = std::fs::remove_file(&current);
    }
}

#[cfg(windows)]
pub(crate) fn process_alive(pid: u32) -> bool {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, process_id: u32) -> *mut c_void;
        fn GetExitCodeProcess(process: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    const QUERY_LIMITED: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: plain Win32 calls; the handle is closed before returning and `code` is a valid location.
    unsafe {
        let handle = OpenProcess(QUERY_LIMITED, 0, pid);
        if handle.is_null() {
            // no such process, or one that may not be asked about: only the first means dead
            return std::io::Error::last_os_error().raw_os_error() != Some(87);
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok == 0 || code == STILL_ACTIVE
    }
}

#[cfg(unix)]
pub(crate) fn process_alive(pid: u32) -> bool {
    unsafe extern "C" {
        #[link_name = "kill"]
        fn sys_kill(pid: i32, signal: i32) -> i32;
    }
    // SAFETY: `kill(2)` with signal 0 only asks whether the process exists.
    let answer = unsafe { sys_kill(pid as i32, 0) };
    answer == 0 || std::io::Error::last_os_error().raw_os_error() == Some(1)
}

// ------------------------------------------------------------------------------------------------- the record

/// What the record says of the move that made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Told {
    /// A switch to this branch.
    Switch(String),
    /// The making of this stash, which is complete.
    Stash(Oid),
    /// The way back from a switch that stopped: the record stays that switch's, so that a way back that stops as well can be
    /// tried again, or the switch be finished.
    Back,
    /// Another operation.
    Other,
    /// Nothing: an older version made it.
    Nothing,
}

/// The record of a move that is running or has stopped halfway. Versions before this one read the lines of the files
/// (mode, id, path) and pass over the others.
pub(super) struct Record {
    pub told: Told,
    /// The paths the move meant to write, with what each becomes: what a second try accepts when the file already holds it.
    pub files: HashMap<String, (Oid, u32)>,
    /// The paths it meant to remove (a switch only).
    pub gone: Vec<String>,
    /// Entries of files outside a sparse checkout that it meant to change, with what each becomes.
    pub outside: Vec<(String, Option<(Oid, u32)>)>,
    /// Those of `files` that were certainly written before it stopped. After a kill there is none.
    pub wrote: HashSet<String>,
}

impl Record {
    pub(super) fn load(git_dir: &Path, ids: Format) -> Option<Record> {
        let text = std::fs::read_to_string(git_dir.join(RECORD)).ok()?;
        let mut lines = text.lines();
        if lines.next() != Some("sgd-written 1") {
            return None;
        }
        let mut record = Record {
            told: Told::Nothing,
            files: HashMap::new(),
            gone: Vec::new(),
            outside: Vec::new(),
            wrote: HashSet::new(),
        };
        for line in lines {
            let mut parts = line.splitn(3, ' ');
            let (Some(kind), Some(id), Some(rest)) = (parts.next(), parts.next(), parts.next()) else { continue };
            match kind {
                "to" => record.told = Told::Switch(rest.to_string()),
                "stash" => record.told = ids.parse(id).map_or(Told::Other, Told::Stash),
                "by" => record.told = Told::Other,
                "gone" => record.gone.push(rest.to_string()),
                "outside:gone" => record.outside.push((rest.to_string(), None)),
                "wrote" => drop(record.wrote.insert(rest.to_string())),
                _ => {
                    let outside = kind.strip_prefix("outside:");
                    if let (Ok(mode), Ok(id)) = (u32::from_str_radix(outside.unwrap_or(kind), 8), ids.parse(id)) {
                        match outside {
                            Some(_) => record.outside.push((rest.to_string(), Some((id, mode)))),
                            None => drop(record.files.insert(rest.to_string(), (id, mode))),
                        }
                    }
                }
            }
        }
        Some(record)
    }
}

/// The stash whose making stopped, by the record, and the files that were to be HEAD's again.
pub(crate) fn stash_of_record(repo: &Repository) -> Option<(Oid, HashSet<String>)> {
    let record = Record::load(repo.path(), Format::of(repo).ok()?)?;
    match record.told {
        Told::Stash(id) => Some((id, record.files.into_keys().collect())),
        _ => None,
    }
}

pub(super) fn has_record(git_dir: &Path) -> bool {
    std::fs::symlink_metadata(git_dir.join(RECORD)).is_ok()
}

/// A path that fits in a line of the record.
fn fits(path: &str) -> bool {
    !path.contains(['\n', '\r'])
}

/// Every path of the move that has a target is in it, those an earlier try wrote too: a third try must still know them.
fn save_record(prepared: &Prepared, writes: &[&Job], removals: &[&Job]) -> std::io::Result<()> {
    // the owner's process id: a later try can tell the locks of a switch that was killed from somebody else's
    let mut text = format!("sgd-written 1\nowner {}\n", std::process::id());
    match &prepared.told {
        Told::Back => {
            // (what this move brings back is no longer a file that the switch wrote)
            let back: HashSet<&str> = prepared.jobs.iter().map(|job| job.path.as_str()).collect();
            let before = std::fs::read_to_string(prepared.git_dir.join(RECORD))?;
            for line in before.lines().skip(2) {
                if line.strip_prefix("wrote - ").is_none_or(|path| !back.contains(path)) {
                    text.push_str(line);
                    text.push('\n');
                }
            }
        }
        Told::Switch(name) => {
            text.push_str(&format!("to - {name}\n"));
            for job in removals.iter().filter(|job| fits(&job.path)) {
                text.push_str(&format!("gone - {}\n", job.path));
            }
            for (path, new) in prepared.outside.iter().filter(|(path, _)| fits(path)) {
                text.push_str(&match new {
                    Some((id, mode)) => format!("outside:{mode:o} {id} {path}\n"),
                    None => format!("outside:gone - {path}\n"),
                });
            }
        }
        Told::Stash(id) => text.push_str(&format!("stash {id} -\n")),
        Told::Other | Told::Nothing => text.push_str(&format!("by - {}\n", prepared.operation)),
    }
    let aside = prepared.git_dir.join(SWITCH_ASIDE);
    match prepared.told {
        // (its files are still in the folder when this move is done: `forget_record` puts it back)
        Told::Other if is_of_switch(&prepared.git_dir) => {
            crate::written::write(&aside, std::fs::read(prepared.git_dir.join(RECORD))?)?;
        }
        Told::Switch(_) | Told::Stash(_) => drop(std::fs::remove_file(&aside)),
        _ => {}
    }
    let writes = if prepared.told == Told::Back { &[] } else { writes };
    for job in writes.iter().filter(|job| fits(&job.path)) {
        if let Some((id, mode)) = job.new {
            text.push_str(&format!("{mode:o} {id} {}\n", job.path));
            if job.already {
                text.push_str(&format!("wrote - {}\n", job.path));
            }
        }
    }
    let temporary = prepared.git_dir.join(format!("{RECORD}.{}.tmp", std::process::id()));
    crate::written::write(&temporary, text)
        .and_then(|()| std::fs::rename(&temporary, prepared.git_dir.join(RECORD)))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&temporary);
        })
}

/// The move stops after it wrote these files. (Without this a file that the person changes afterwards is refused by the next
/// try, as after a kill, and nothing is lost: so an error here is not one of the move.)
pub(super) fn record_written(git_dir: &Path, written: &[Vec<u8>]) {
    let paths = written.iter().filter_map(|path| std::str::from_utf8(path).ok()).filter(|path| fits(path));
    let text: String = paths.map(|path| format!("wrote - {path}\n")).collect();
    if let Ok(file) = std::fs::OpenOptions::new().append(true).open(git_dir.join(RECORD)) {
        let _ = crate::written::finish(file, text.as_bytes(), &git_dir.join(RECORD));
    }
}

/// A finished move needs no record. That of a stopped switch it was made on top of is the record again.
pub fn forget_record(git_dir: &Path) {
    let record = git_dir.join(RECORD);
    if std::fs::rename(git_dir.join(SWITCH_ASIDE), &record).is_err() {
        let _ = std::fs::remove_file(record);
    }
}

/// (Bytes: a record that is no text still counts.)
fn is_of_switch(git_dir: &Path) -> bool {
    std::fs::read(git_dir.join(RECORD)).is_ok_and(|text| text.windows(6).any(|word| word == b"\nto - "))
}

// ------------------------------------------------------------------------------------------------ one file

/// What became of one path.
enum Outcome {
    /// Written (or already right): the index entry to put in.
    Wrote(IndexEntry),
    /// [`Outcome::Wrote`], and what its bytes are. Said only of a file that is written whole and closed without an error.
    WroteAs(IndexEntry, WrittenAs),
    /// Written, but the target changed after the proof or the stat is not to be trusted: the entry is the target's with a
    /// stat that never matches, so the file shows as changed.
    WroteUntrusted(IndexEntry),
    /// A removal done (or the file was already gone).
    Removed,
    /// Left alone: a notice, and for a removal the entry is dropped (the file stays, untracked); for a write the entry is
    /// the target's with a stat that never matches.
    Kept(String),
    /// The write failed: a notice and the same entry as `Kept`.
    Failed(String),
    /// The disk is full: the move stops.
    Full(String),
    /// The person cancelled while a large file was written; the file that was there still is. The move stops.
    Cancelled,
    /// The object of a large file changed after the proof; the file that was there still is. The move stops.
    ObjectChanged(String),
    /// The content of a file cannot be read, with the words for it; the file that was there still is. The move stops.
    Unreadable(String),
    /// The working folder was replaced by another one: the move stops, nothing more is removed.
    Replaced,
}

impl Outcome {
    /// Whether no other file is written after it.
    fn ends_writing(&self) -> bool {
        matches!(self, Outcome::Full(_) | Outcome::Cancelled | Outcome::ObjectChanged(_) | Outcome::Unreadable(_))
    }
}

struct Worker<'a> {
    prepared: &'a Prepared,
    /// Where the contents are read: the caller's store, for the worker of its thread, or one that the worker opens.
    odb: std::cell::OnceCell<Odb<'a>>,
    /// How many jobs of the move are finished (a removal or a write, whatever came of it).
    finished: &'a AtomicUsize,
    /// What the move's workers created themselves.
    made: &'a Mutex<Made>,
    /// How many removals this worker made since it looked at the working folder's identity.
    since_root_look: u32,
    /// The folders this worker found to be real folders (not links) since the cache was last cleared: a write does not
    /// look at them again. Cleared every [`FOLDER_CACHE_FILES`] writes and at every root look of a removal.
    checked: HashSet<PathBuf>,
    /// Writes since `checked` was cleared.
    since_flush: u32,
    #[cfg(windows)]
    held: HeldFolder,
}

/// The folder that a worker removes files from, held open (Windows, NTFS). While it is, neither it nor a folder above it can be
/// moved, removed or exchanged for a link. So the folders are looked at once and not for each file, and a file is opened
/// by its name in that very folder.
#[cfg(windows)]
#[derive(Default)]
struct HeldFolder {
    /// Where the working folder really is, when its file system keeps that promise. None: not asked yet.
    root: Option<Option<std::ffi::OsString>>,
    /// The folder's path below the working folder, and its handle.
    now: Option<(String, std::fs::File)>,
}

/// How many files a worker writes before it looks at the folders above them again (Git itself keeps its leading-path
/// check for a whole checkout; a folder replaced by a link is noticed within this many files).
const FOLDER_CACHE_FILES: u32 = 16;

/// How many files of one folder a worker removes at a time.
const REMOVED_TOGETHER: usize = 64;

/// The removals in pieces of work: files of one folder. Workers that remove files of the same folder wait for each other.
fn by_folder<'j>(removals: &'j [&'j Job]) -> Vec<&'j [&'j Job]> {
    let folder = |job: &Job| job.path.rfind('/').map(|at| at + 1).unwrap_or_default();
    let together = |a: &&Job, b: &&Job| a.path[..folder(a)] == b.path[..folder(b)];
    removals.chunk_by(together).flat_map(|jobs| jobs.chunks(REMOVED_TOGETHER)).collect()
}

/// How many removals a worker makes between two looks at the working folder's identity.
const ROOT_LOOK_EVERY: u32 = 32;

/// A name as a file system that ignores capitals may compare it. It may fold more than the disk does (`ß` and `ss`): what
/// it finds is only a suspicion, which [`Lost::is_real`] checks on the disk.
pub(crate) fn fold_name(name: &str) -> String {
    if name.is_ascii() {
        return name.to_ascii_lowercase();
    }
    let name = if cfg!(target_os = "macos") { crate::same_names::composed(name) } else { name.into() };
    name.chars().flat_map(char::to_uppercase).flat_map(char::to_lowercase).collect()
}

/// What a disk that ignores capitals makes of the writes of one move (see [`find_clashes`]).
#[derive(Debug, Default, PartialEq)]
struct Clashes {
    /// The writes another write takes the place of, by their position in the move.
    lost: BTreeMap<usize, Lost>,
    /// The folders that the move spells in more than one way, each as the write that makes it first spells it, a folder
    /// before the ones inside it.
    folders: Vec<String>,
}

/// Where one write loses its place to another.
#[derive(Debug, PartialEq)]
struct Lost {
    /// The part of its path that the other one takes, as it spells it.
    place: String,
    /// The same place as the write that has it in the end spells it.
    taker: String,
}

impl Lost {
    /// Whether the disk really has one thing under both names; asked when the taker is written. A disk (or one folder of
    /// it) that tells capitals apart has two, or nothing yet under the first. No link is followed.
    fn is_real(&self, workdir: &Path) -> bool {
        let (place, taker) = (workdir.join(&self.place), workdir.join(&self.taker));
        match (super::lock_owner::file_identity(&place), super::lock_owner::file_identity(&taker)) {
            (Some(place), Some(taker)) => place == taker,
            // a file system without file ids: what is there is somebody's, and is not written over
            _ => std::fs::symlink_metadata(&place).is_ok(),
        }
    }

    /// Why the file `path`, which lost its place so, was not written.
    fn reason(&self, path: &str) -> String {
        let Lost { place, taker } = self;
        if place == taker {
            // (no tree has both; a stash can, with its untracked files)
            return if place == path {
                format!("{path} was not written (a folder is needed there)")
            } else {
                format!("{path} was not written ({place} is a file where a folder is needed)")
            };
        }
        let whose = if place == path { path.to_string() } else { format!("{path} is in {place}, which") };
        let differs = if place.to_lowercase() == taker.to_lowercase() {
            "differs only in capitals from another path of the branch, and this disk holds only one of them"
        } else {
            "has the same name for this disk as another path of the branch"
        };
        format!("{whose} {differs}; it was not written")
    }
}

/// The size Git records for a file that its clone writes and then replaces with another spelling of the name: that of
/// what it wrote first; every other field of the stat stays zero. Git takes an entry whose size is not the file's for
/// changed without reading either, so this must be the size of the writer's own conversion; 0, which makes Git compare
/// the content, when it cannot be told (and for a submodule).
fn written_size(prepared: &Prepared, odb: Option<&Odb<'_>>, job: &Job) -> u32 {
    let Some((id, mode)) = job.new.filter(|(_, mode)| *mode != GITLINK) else { return 0 };
    if let Some(source) = &job.lfs {
        return super::size_in_the_index(source.pointer.size);
    }
    let Some(Ok(blob)) = odb.map(|odb| super::find_blob(odb, id)) else { return 0 };
    if mode == SYMLINK {
        return blob.data().len() as u32;
    }
    let plan = job.plan.unwrap_or(Plan::UNTOUCHED);
    prepared.converter.to_worktree(plan, blob.data(), id).len() as u32
}

/// Whether two writes make the same file, byte for byte.
fn same_file(one: &Job, other: &Job) -> bool {
    one.new.is_some() && one.new == other.new && one.plan == other.plan && one.lfs == other.lfs
}

/// The entry of `lost` gets the stat of `taker`, the same file under its other spelling. Git's clone writes both, one
/// directly after the other, and records for the first what it wrote. Windows' file times have a coarse clock, so that
/// both files nearly always have one time: Git's first entry then fits the second file, and nothing shows as changed.
/// (On macOS the two times differ, and Git shows the first name as changed until something refreshes the index.)
fn share_stat(entries: &mut [IndexEntry], lost: &str, taker: &str) {
    let find = |entries: &[IndexEntry], path: &str| entries.iter().position(|entry| entry.path == path.as_bytes());
    if let (Some(lost), Some(taker)) = (find(entries, lost), find(entries, taker))
        && entries[lost].file_size == entries[taker].file_size
    {
        let path = std::mem::take(&mut entries[lost].path);
        entries[lost] = IndexEntry { path, ..copy_of(&entries[taker]) };
    }
}

pub(super) fn copy_of(entry: &IndexEntry) -> IndexEntry {
    IndexEntry {
        ctime: entry.ctime,
        mtime: entry.mtime,
        dev: entry.dev,
        ino: entry.ino,
        mode: entry.mode,
        uid: entry.uid,
        gid: entry.gid,
        file_size: entry.file_size,
        id: entry.id,
        flags: entry.flags,
        flags_extended: entry.flags_extended,
        path: entry.path.clone(),
    }
}

/// What stands at one (folded) name while the writes are played through in Git's order.
enum Place {
    File(usize),
    /// A folder: the write that makes it (and the length of the folder's name in its path), and the submodules it is.
    Folder {
        maker: (usize, usize),
        submodules: Vec<usize>,
    },
}

/// Which writes end up without a file on a disk that ignores capitals. Git writes a branch's files in the index's order
/// and removes what stands in the way of each, so the last one stays: `C.TXT` goes for `c.txt`, `B/x` for a file `b`, a
/// file `A` for `a/x`; a folder keeps the spelling it was first made with. Here the order is played through on the names
/// alone, so that nothing has to be written only to be removed again.
///
/// `first_checkout`: Git's *clone* differs from its switch in one case. A folder with files in it stays where a link of
/// the same name comes after it (`D/x`, then a link `d`: the switch ends with the link, the clone with `D/x`).
fn find_clashes(writes: &[&Job], first_checkout: bool) -> Clashes {
    // nearly every move has no such names: one look at each path and each folder says so
    let mut files: HashSet<String> = HashSet::with_capacity(writes.len());
    let mut folders: HashMap<String, &str> = HashMap::new();
    let mut last = "";
    let mut suspected = false;
    for job in writes {
        suspected |= !files.insert(fold_name(&job.path));
        let mut folder = job.path.rsplit_once('/').map_or("", |(folder, _)| folder);
        if folder == last {
            continue;
        }
        last = folder;
        while !folder.is_empty() {
            match folders.entry(fold_name(folder)) {
                // the same folder as before: the ones above it are known too
                Entry::Occupied(known) if *known.get() == folder => break,
                Entry::Occupied(_) => suspected = true,
                Entry::Vacant(free) => {
                    free.insert(folder);
                }
            }
            folder = folder.rsplit_once('/').map_or("", |(above, _)| above);
        }
    }
    if !suspected && !folders.keys().any(|folder| files.contains(folder)) {
        return Clashes::default();
    }

    let mut order: Vec<usize> = (0..writes.len()).collect();
    order.sort_by(|a, b| writes[*a].path.as_bytes().cmp(writes[*b].path.as_bytes()));
    let mut places: BTreeMap<String, Place> = BTreeMap::new();
    let mut spellings: HashMap<String, &str> = HashMap::new();
    let mut mixed: HashSet<String> = HashSet::new();
    // each write that lost its place, and how many parts of its path the other one took
    let mut lost: BTreeMap<usize, usize> = BTreeMap::new();
    let depth = |path: &str| path.split('/').count();
    for at in order {
        let path = writes[at].path.as_str();
        for (end, _) in path.match_indices('/') {
            let key = fold_name(&path[..end]);
            if *spellings.entry(key.clone()).or_insert(&path[..end]) != &path[..end] {
                mixed.insert(key.clone());
            }
            if !matches!(places.get(&key), Some(Place::Folder { .. })) {
                let folder = Place::Folder { maker: (at, end), submodules: Vec::new() };
                if let Some(Place::File(other)) = places.insert(key, folder) {
                    lost.insert(other, depth(&writes[other].path));
                }
            }
        }
        let key = fold_name(path);
        if writes[at].new.is_some_and(|(_, mode)| mode == GITLINK) {
            // a submodule needs a folder there, and any folder will do
            if *spellings.entry(key.clone()).or_insert(path) != path {
                mixed.insert(key.clone());
            }
            if let Some(Place::Folder { submodules, .. }) = places.get_mut(&key) {
                submodules.push(at);
                continue;
            }
            let folder = Place::Folder { maker: (at, path.len()), submodules: vec![at] };
            if let Some(Place::File(other)) = places.insert(key, folder) {
                lost.insert(other, depth(&writes[other].path));
            }
            continue;
        }
        // a folder goes with everything in it (`0` is the character after `/`)
        let inside: Vec<String> =
            places.range(format!("{key}/")..format!("{key}0")).map(|(name, _)| name.clone()).collect();
        if first_checkout && !inside.is_empty() && writes[at].new.is_some_and(|(_, mode)| mode == SYMLINK) {
            lost.insert(at, depth(path));
            continue;
        }
        for name in inside.iter().chain([&key]) {
            let others = match places.remove(name) {
                Some(Place::File(other)) => vec![other],
                Some(Place::Folder { submodules, .. }) => submodules,
                None => continue,
            };
            lost.extend(others.into_iter().map(|other| (other, depth(path))));
        }
        places.insert(key, Place::File(at));
    }
    let mut clashes = Clashes::default();
    for (at, parts) in lost {
        // the name itself, or the nearest one above it that is still there: what took it may have been replaced as well
        let names: Vec<&str> = writes[at].path.split('/').collect();
        let found = (1..=parts).rev().find_map(|parts| {
            let place = names[..parts].join("/");
            let taker = match places.get(&fold_name(&place))? {
                Place::File(other) => writes[*other].path.clone(),
                Place::Folder { maker: (other, end), .. } => writes[*other].path[..*end].to_string(),
            };
            Some(Lost { place, taker })
        });
        clashes.lost.insert(at, found.expect("a place is lost to something"));
    }
    for (key, place) in &places {
        if let Place::Folder { maker: (at, end), .. } = place
            && mixed.contains(key)
        {
            clashes.folders.push(writes[*at].path[..*end].to_string());
        }
    }
    clashes
}

/// How often one folder may be made by "another worker" (creating answers "exists") while looking at it still answers
/// "not found" before the walk gives up: the two answers together mean the folder is not one this move can use (a
/// dangling junction, a name the system hides), and waiting would never end.
const FOLDER_ATTEMPTS: usize = 8;

/// Looks at every folder from `workdir` down to the parent of `path`: none may be a link, a junction or a file. With
/// `create` the missing ones are made; without it a missing one answers `None` (nothing is there). `look` and `make`
/// are the file system's answers to looking at a folder and to creating one (they are the system's own, except in the
/// tests).
fn walk_folders(
    workdir: &Path,
    path: &str,
    create: bool,
    look: &dyn Fn(&Path) -> std::io::Result<std::fs::Metadata>,
    make: &dyn Fn(&Path) -> std::io::Result<()>,
) -> Result<Option<PathBuf>, String> {
    walk_folders_cached(workdir, path, create, look, make, None)
}

/// [`walk_folders`] that does not look again at a folder in `checked` (the folders this worker found to be real folders
/// since the cache was last cleared); the ones it looks at and finds so are added.
fn walk_folders_cached(
    workdir: &Path,
    path: &str,
    create: bool,
    look: &dyn Fn(&Path) -> std::io::Result<std::fs::Metadata>,
    make: &dyn Fn(&Path) -> std::io::Result<()>,
    mut checked: Option<&mut HashSet<PathBuf>>,
) -> Result<Option<PathBuf>, String> {
    let mut current = workdir.to_path_buf();
    let parts: Vec<&str> = path.split('/').collect();
    for part in &parts[..parts.len() - 1] {
        current.push(part);
        if checked.as_deref().is_some_and(|known| known.contains(&current)) {
            continue;
        }
        let mut exists_but_not_found = 0usize;
        loop {
            match look(&current) {
                Ok(meta) => {
                    if is_link(&meta) {
                        return Err(format!("{} is a link, which is not followed", rel(workdir, &current)));
                    }
                    if !meta.is_dir() {
                        return Err(format!("{} is a file where a folder is needed", rel(workdir, &current)));
                    }
                    if let Some(known) = checked.as_deref_mut() {
                        known.insert(current.clone());
                    }
                    break;
                }
                Err(error) if crate::not_there::is_missing(&error) && !create => return Ok(None),
                Err(error) if crate::not_there::is_missing(&error) => match make(&current) {
                    Ok(()) => {}
                    // another worker made it: look again, a few times
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                        exists_but_not_found += 1;
                        if exists_but_not_found >= FOLDER_ATTEMPTS {
                            return Err(format!(
                                "{} cannot be made and cannot be looked at: the system says it exists and that it \
                                 is not there",
                                rel(workdir, &current)
                            ));
                        }
                        std::thread::yield_now();
                    }
                    Err(error) => {
                        return Err(format!("{}: {}", rel(workdir, &current), reason(&error)));
                    }
                },
                Err(error) => return Err(format!("{}: {}", rel(workdir, &current), reason(&error))),
            }
        }
    }
    Ok(Some(current))
}

#[cfg(test)]
mod folder_walk_tests {
    use super::*;

    /// L11: "exists" when making and "not found" when looking, for ever, used to spin with the index locked.
    #[test]
    fn a_folder_that_exists_and_is_not_there_is_refused_not_waited_for() {
        let looks = std::cell::Cell::new(0usize);
        let result = walk_folders(
            Path::new("work"),
            "a/b/file.txt",
            true,
            &|_| {
                looks.set(looks.get() + 1);
                assert!(looks.get() < 10_000, "the walk never ends");
                Err(std::io::Error::from(std::io::ErrorKind::NotFound))
            },
            &|_| Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists)),
        );
        let message = result.expect_err("refused");
        assert!(message.contains("a cannot be made and cannot be looked at"), "{message}");
        assert!(looks.get() <= FOLDER_ATTEMPTS + 1, "{}", looks.get());
    }

    /// Another worker making the folder at the same time is still fine: one more look finds it.
    #[test]
    fn a_folder_another_worker_made_is_found_on_the_next_look() {
        let dir = std::env::temp_dir().join(format!("sgd-walk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let made = std::cell::Cell::new(false);
        let result = walk_folders(
            &dir,
            "a/file.txt",
            true,
            &|folder| {
                if made.get() { std::fs::symlink_metadata(&dir) } else { Err(std::io::ErrorKind::NotFound.into()) }
                    .inspect(|_| {
                        let _ = folder;
                    })
            },
            &|_| {
                made.set(true);
                Err(std::io::ErrorKind::AlreadyExists.into())
            },
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert!(result.is_ok(), "{result:?}");
    }
}

impl<'a> Worker<'a> {
    fn odb(&self) -> Result<&Odb<'a>, String> {
        if self.odb.get().is_none() {
            let own = self.prepared.objects.open().map_err(|e| e.message().to_string())?;
            let _ = self.odb.set(own);
        }
        Ok(self.odb.get().expect("opened"))
    }

    /// The content of a file cannot be read. A damaged object stops the move, as it stops Git
    /// (`native_pack_checks`). The move goes on without a file whose object went missing after the proof or is of another
    /// kind, as Git's switch does, or has the content of another, which Git would write (`native_wrong_blob`). A clone names
    /// each file that it could not write.
    fn no_content(&self, job: &Job, id: Oid, error: &git2::Error) -> Outcome {
        let another_kind = || {
            let header = self.odb().ok().and_then(|odb| odb.read_header(id).ok());
            header.is_some_and(|(_, kind)| kind != git2::ObjectType::Blob)
        };
        if self.prepared.first_checkout
            || matches!(error.code(), git2::ErrorCode::NotFound | git2::ErrorCode::HashsumMismatch)
            || another_kind()
        {
            return Outcome::Failed(format!("{} was not written ({})", job.path, error.message()));
        }
        Outcome::Unreadable(format!("the content of {} cannot be read ({})", job.path, error.message()))
    }

    fn target(&self, job: &Job) -> PathBuf {
        self.prepared.workdir.join(&job.path)
    }

    /// Looks at every folder from the working folder down to the parent of `path`: none may be a link, a junction or
    /// a file. With `create` the missing ones are made; without it a missing one answers `None` (nothing is there).
    fn walk_parents(&self, path: &str, create: bool) -> Result<Option<PathBuf>, String> {
        walk_folders(&self.prepared.workdir, path, create, &|folder| std::fs::symlink_metadata(folder), &|folder| {
            std::fs::create_dir(folder)
        })
    }

    /// Whether there is at `path` what the proof saw. A change time or a number that is another one may be an edit whose
    /// modification time was put back, or no edit (another mode, a hard link more or less, one of this move's too): the
    /// content is compared then, and what cannot be compared counts as changed.
    fn is_as_seen(&self, now: &Seen, job: &Job, path: &Path) -> bool {
        if now != &job.seen {
            return false;
        }
        let is_known = || {
            let known = self.prepared.digests.get(&job.path);
            known.is_none_or(|known| digest(path, now.kind).is_ok_and(|digest| digest == *known))
        };
        let (Some(then), Some(stamp)) = (job.seen.stamp, now.stamp) else { return is_known() };
        then == stamp && is_known() || self.holds_what_was_proved(job, path) && second_look(path).0.stamp == Some(stamp)
    }

    /// Whether the file has the content the index has for it (or, already written, the target's).
    fn holds_what_was_proved(&self, job: &Job, path: &Path) -> bool {
        let Some((id, mode)) = (if job.already { job.new } else { job.old }) else { return false };
        let Some(Ok(blob)) = self.odb().ok().map(|odb| super::find_blob(odb, id)) else { return false };
        let content = blob.data();
        let plan = job.plan.unwrap_or(Plan::UNTOUCHED);
        let worktree = self.prepared.converter.to_worktree(plan, content, id);
        if std::fs::symlink_metadata(path).is_ok_and(|meta| crate::native_ignore::is_special(&meta.file_type())) {
            return false;
        }
        if job.seen.kind == Kind::File && [content, &worktree[..]].iter().any(|text| pointer::decode(text).is_some()) {
            // (read to its end: half an answer would call the file changed)
            let reading = Reading::new(&crate::Cancel::new());
            return leaving::state(path, content, &worktree, &reading).is_ok_and(|state| state != State::Changed);
        }
        if job.seen.kind == Kind::Link || mode == SYMLINK {
            return std::fs::read_link(path).is_ok_and(|target| super::worktree_guard::link_bytes(&target) == content);
        }
        crate::plain_file::read(path).is_ok_and(|bytes| bytes == content || bytes == *worktree)
    }

    fn parent(&mut self, path: &str) -> Result<PathBuf, String> {
        if self.since_flush >= FOLDER_CACHE_FILES {
            self.checked.clear();
            self.since_flush = 0;
        }
        self.since_flush += 1;
        let made = self.made;
        walk_folders_cached(
            &self.prepared.workdir,
            path,
            true,
            &|folder| std::fs::symlink_metadata(folder),
            &|folder| {
                std::fs::create_dir(folder)?;
                Made::folder(made, folder);
                Ok(())
            },
            Some(&mut self.checked),
        )
        .map(|folder| folder.expect("created"))
    }

    fn remove(&mut self, job: &Job) -> Outcome {
        let outcome = self.remove_job(job);
        self.finished.fetch_add(1, Ordering::Relaxed);
        outcome
    }

    fn write(&mut self, job: &Job) -> Outcome {
        if self.prepared.first_checkout {
            crate::network_clone_files::inject_writer_panic();
        }
        let outcome = self.write_job(job);
        self.finished.fetch_add(1, Ordering::Relaxed);
        outcome
    }

    /// [`second_look`] by the file's name in its folder, which is held from its first file on. None: the folder cannot be held,
    /// or the look has no clear answer there; the look by the whole path is made then, with the folders above looked at.
    #[cfg(windows)]
    fn look_in_held_folder(
        &mut self,
        job: &Job,
        path: &Path,
    ) -> Option<(Seen, Option<std::fs::Metadata>, Option<std::fs::File>)> {
        let (folder, name) = job.path.rsplit_once('/').unwrap_or(("", &job.path));
        if self.held.now.as_ref().is_none_or(|(held, _)| held != folder) {
            self.held.now = None;
            let workdir = &self.prepared.workdir;
            let real_root = || {
                let root = super::path_removal::hold_folder(workdir)?;
                super::path_removal::pinned_walk_holds(workdir).then(|| super::path_removal::real_path(&root))?
            };
            let mut place = self.held.root.get_or_insert_with(real_root).clone()?;
            for part in folder.split('/').filter(|part| !part.is_empty()) {
                place.push("\\");
                place.push(part);
            }
            let held = super::path_removal::hold_folder(path.parent()?)?;
            super::failpoint("worktree:folder-opened").ok()?;
            // The way to it may have led through a link that is gone again, so the folder itself is asked where it is. That
            // stays so until it is let go, and so does what is looked at now.
            if super::path_removal::real_path(&held)? != place
                || !matches!(self.walk_parents(&job.path, false), Ok(Some(_)))
                || !self.prepared.root_holds()
            {
                return None;
            }
            self.held.now = Some((folder.to_string(), held));
            super::failpoint("worktree:folder-held").ok()?;
        }
        let (_, held) = self.held.now.as_ref()?;
        let access = READ_ATTRIBUTES | WRITE_ATTRIBUTES;
        match super::path_removal::open_below(held, std::ffi::OsStr::new(name), access, false) {
            Ok(file) => {
                let meta = file.metadata().ok()?;
                Some((seen_open(&file, &meta, path), Some(meta), Some(file)))
            }
            Err(error) if crate::not_there::is_absent(&error) => Some((MISSING, None, None)),
            Err(_) => None,
        }
    }

    #[cfg(not(windows))]
    fn look_in_held_folder(
        &mut self,
        _job: &Job,
        _path: &Path,
    ) -> Option<(Seen, Option<std::fs::Metadata>, Option<std::fs::File>)> {
        None
    }

    /// Whether a plain file stands in the place of a folder above `path`. No link and no junction is one.
    fn is_below_a_file(&self, path: &str) -> bool {
        let mut above = path.match_indices('/').map(|(at, _)| see(&self.prepared.workdir.join(&path[..at])).kind);
        above.find(|kind| *kind != Kind::Dir) == Some(Kind::File)
    }

    /// [`second_look`] at the file that is open since the proof's look, when its name still leads to it. None: nothing was
    /// kept for this path, or another file has the name by now; the look is made by the name then.
    fn look_at_held(&self, job: &Job, path: &Path) -> Option<(Seen, Option<std::fs::Metadata>, Option<std::fs::File>)> {
        let file = self.prepared.held.take(&job.path)?;
        let meta = file.metadata().ok()?;
        #[cfg(windows)]
        let seen = seen_open(&file, &meta, path);
        #[cfg(not(windows))]
        let seen = seen_of(&meta, path);
        Some((seen, Some(meta), Some(file)))
    }

    fn remove_job(&mut self, job: &Job) -> Outcome {
        if self.since_root_look.is_multiple_of(ROOT_LOOK_EVERY) {
            self.checked.clear();
            self.since_flush = 0;
        }
        if self.since_root_look.is_multiple_of(ROOT_LOOK_EVERY) && !self.prepared.root_holds() {
            return Outcome::Replaced;
        }
        self.since_root_look = self.since_root_look.wrapping_add(1);
        let path = self.target(job);
        let was_gitlink = job.old.is_some_and(|(_, mode)| mode == GITLINK);
        let is_file = !was_gitlink && matches!(job.seen.kind, Kind::File | Kind::Link);
        // (a file that is open since the proof told where it is: below the working folder, and no link is on the way)
        let looked =
            if is_file { self.look_at_held(job, &path).or_else(|| self.look_in_held_folder(job, &path)) } else { None };
        // a folder above may have been replaced by a link (or moved away) since the proof: never remove through one
        if looked.is_none() {
            match self.walk_parents(&job.path, false) {
                Ok(None) => return Outcome::Removed,
                Ok(Some(_)) => {}
                // (the folder has become a file, by an earlier try, and the proof saw it so)
                Err(_) if job.seen.kind == Kind::Missing && self.is_below_a_file(&job.path) => return Outcome::Removed,
                Err(reason) => return Outcome::Kept(format!("{} was left as it is ({reason})", job.path)),
            }
        }
        if was_gitlink {
            // a submodule's folder goes only when it is empty (or is gone already), and stays with what it holds, as with Git
            let removed = std::fs::remove_dir(&path);
            return match removed {
                Err(_) if see(&path).kind == Kind::Dir => {
                    Outcome::Kept(format!("{} was left in place: it is a submodule, and it holds files", job.path))
                }
                _ => Outcome::Removed,
            };
        }
        // the second look and the delete on one handle (see `write_in_place_with`)
        let (now, meta, held) = looked.unwrap_or_else(|| second_look(&path));
        if now.kind == Kind::Missing {
            return Outcome::Removed;
        }
        if !self.is_as_seen(&now, job, &path) {
            return Outcome::Kept(format!("{} changed while {} and was left as it is", job.path, self.prepared.during));
        }
        let removed = match now.kind {
            Kind::Dir => {
                drop(held);
                clear_readonly(&path);
                std::fs::remove_dir(&path)
            }
            _ => delete_seen(held, &path, meta.as_ref()),
        };
        match removed {
            Ok(()) => Outcome::Removed,
            Err(error) if disk_full(&error) => Outcome::Full(reason(&error)),
            Err(error) => {
                Outcome::Kept(format!("{} could not be removed ({}) and was left as it is", job.path, reason(&error)))
            }
        }
    }

    fn write_job(&mut self, job: &Job) -> Outcome {
        let (id, mode) = job.new.expect("a write has a target");
        let path = self.target(job);
        if self.prepared.edited.contains(&job.path) {
            return Outcome::Kept(format!(
                "{} was changed after the switch that stopped had written it, and stays as you have it; it shows as changed",
                job.path
            ));
        }
        if job.already {
            // the content was compared in the proof: the file must still be the one the proof saw, or a save in between
            // would be recorded as unchanged
            if !self.is_as_seen(&see(&path), job, &path) {
                return Outcome::Kept(format!(
                    "{} changed while {} and was left as it is; it shows as changed",
                    job.path, self.prepared.during
                ));
            }
            return match std::fs::symlink_metadata(&path) {
                Ok(meta) => Outcome::Wrote(entry_from(&job.path, mode, id, Some(&stat_of(&meta)))),
                Err(error) => Outcome::Failed(format!("{} could not be looked at ({})", job.path, reason(&error))),
            };
        }
        let parent = match self.parent(&job.path) {
            Ok(parent) => parent,
            Err(reason) => return Outcome::Failed(format!("{} was not written ({reason})", job.path)),
        };
        if mode == GITLINK {
            // (Git never compares a submodule by the stat of its folder; a clone's entry has it as Git's has)
            let entry = || {
                let meta = std::fs::symlink_metadata(&path).ok().filter(|_| self.prepared.first_checkout);
                entry_from(&job.path, mode, id, meta.map(|meta| stat_of(&meta)).as_ref())
            };
            // a file or link that becomes a submodule goes first: the second look and the delete on one handle, as in a
            // removal. One that is not what the proof saw stays, and so does a folder
            if matches!(job.old, Some((_, old)) if old != GITLINK) {
                let (now, meta, held) = self.look_at_held(job, &path).unwrap_or_else(|| second_look(&path));
                if !self.is_as_seen(&now, job, &path) {
                    return Outcome::Kept(format!(
                        "{} changed while {} and was left as it is; it shows as changed",
                        job.path, self.prepared.during
                    ));
                }
                if !matches!(now.kind, Kind::Missing | Kind::Dir)
                    && let Err(error) = delete_seen(held, &path, meta.as_ref())
                {
                    return Outcome::Kept(format!(
                        "{} could not be removed ({}) and was left as it is; it shows as changed",
                        job.path,
                        reason(&error)
                    ));
                }
            }
            return match std::fs::create_dir(&path) {
                Ok(()) => {
                    Made::file(self.made, &path);
                    Outcome::Wrote(entry())
                }
                // a folder is what a submodule needs; a link in its place is never taken for one
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if see(&path).kind == Kind::Dir {
                        Outcome::Wrote(entry())
                    } else {
                        self.in_the_way(job)
                    }
                }
                Err(error) => Outcome::Failed(format!("{} was not made ({})", job.path, reason(&error))),
            };
        }
        if mode == SYMLINK && self.prepared.first_checkout {
            return self.link_in_place(job, &path, id);
        }
        if let Some(source) = &job.lfs {
            return self.write_large(source, job, &path, id, mode);
        }
        // (without `core.symlinks` a link is a plain file that holds the target)
        if mode != SYMLINK || !self.prepared.settings.symlinks {
            return self.write_in_place(job, &path, id, mode);
        }
        let unreadable = self.odb().ok().and_then(|odb| super::find_blob(odb, id).err());
        if let Some(error) = unreadable {
            return self.no_content(job, id, &error);
        }
        let temporary = parent.join(temp_name_for(std::process::id(), &job.path));
        let made = self.make_temporary(job, &temporary, id, mode);
        let made = match made {
            Ok(made) => made,
            Err(error) => {
                remove_temporary(&temporary);
                return if disk_full(&error) {
                    Outcome::Full(reason(&error))
                } else {
                    Outcome::Failed(format!("{} was not written ({})", job.path, reason(&error)))
                };
            }
        };
        let temporary_meta = made;
        // The link is there under another name before the old file goes: where no link can be made (Windows without the right to)
        // the old one stays. Then as with a file: the look and the delete on one handle, and the new one takes the name
        // only while it is free.
        let (now, meta, held) = self.look_at_held(job, &path).unwrap_or_else(|| second_look(&path));
        if !self.is_as_seen(&now, job, &path) {
            // a folder that the proof saw (its files were removed, it may be gone or left empty) is not a change
            let folder_went = job.seen.kind == Kind::Dir && matches!(now.kind, Kind::Dir | Kind::Missing);
            if !folder_went {
                remove_temporary(&temporary);
                return Outcome::Kept(format!(
                    "{} changed while {} and was left as it is; it shows as changed",
                    job.path, self.prepared.during
                ));
            }
        }
        let shows = self.prepared.shows();
        let removes_old = matches!(now.kind, Kind::File | Kind::Link);
        if removes_old {
            if let Err(error) = delete_seen(held, &path, meta.as_ref()) {
                remove_temporary(&temporary);
                return Outcome::Failed(format!("{} was not written ({}){shows}", job.path, reason(&error)));
            }
        } else {
            drop(held);
        }
        if now.kind == Kind::Dir && remove_empty_tree(&path).is_err() {
            remove_temporary(&temporary);
            return Outcome::Failed(format!("{} is a folder with files in it and was not replaced", job.path));
        }
        let placed = super::failpoint(&format!("worktree:place:{}", job.path))
            .and_then(|()| super::large_file::move_to_free_name(&temporary, &path));
        if let Err(error) = placed {
            remove_temporary(&temporary);
            if taken(&error, &path) {
                return self.in_the_way(job);
            }
            let gone_note = if removes_old { "; the old file is gone" } else { "" };
            return if disk_full(&error) {
                Outcome::Full(format!("{}{gone_note}", reason(&error)))
            } else {
                Outcome::Failed(format!("{} was not written ({}){gone_note}{shows}", job.path, reason(&error)))
            };
        }
        Made::file(self.made, &path);
        let entry = entry_from(&job.path, mode, id, Some(&stat_of(&temporary_meta)));
        // the stat of the file we wrote, unless somebody saved it between the rename and now
        match std::fs::symlink_metadata(&path) {
            Ok(after)
                if after.len() == temporary_meta.len() && after.modified().ok() == temporary_meta.modified().ok() =>
            {
                Made::left(self.made, &path, &after);
                Outcome::Wrote(IndexEntry {
                    ctime: IndexTime::new(stat_of(&after).ctime.0, stat_of(&after).ctime.1),
                    ..entry
                })
            }
            _ => Outcome::WroteUntrusted(entry_from(&job.path, mode, id, None)),
        }
    }

    /// Something this move did not put there has the name: it is somebody's, and stays.
    fn in_the_way(&self, job: &Job) -> Outcome {
        Outcome::Kept(format!(
            "{} was made by another program while {} and was left as it is; it shows as changed",
            job.path, self.prepared.during
        ))
    }

    /// A link of a first checkout, made at its own name: creating a link never replaces what is there, where the rename
    /// of a temporary one would. Without `core.symlinks` it is a plain file that holds the target, as Git writes it.
    fn link_in_place(&mut self, job: &Job, path: &Path, id: Oid) -> Outcome {
        if !self.prepared.settings.symlinks {
            return self.write_in_place(job, path, id, SYMLINK);
        }
        let failed = |text: String| Outcome::Failed(format!("{} was not written ({text})", job.path));
        if let Err(error) = super::failpoint(&format!("worktree:create:{}", job.path)) {
            return failed(reason(&error));
        }
        let root = self.prepared.workdir.clone();
        let made = match self.odb() {
            Ok(odb) => match super::find_blob(odb, id) {
                Ok(blob) => make_link(blob.data(), path, true, &root),
                Err(error) => return failed(error.message().to_string()),
            },
            Err(text) => return failed(text),
        };
        match made {
            Ok(meta) => {
                Made::file(self.made, path);
                Made::left(self.made, path, &meta);
                Outcome::Wrote(entry_from(&job.path, SYMLINK, id, Some(&stat_of(&meta))))
            }
            Err(error) if disk_full(&error) => Outcome::Full(reason(&error)),
            Err(error) if taken(&error, path) => self.in_the_way(job),
            Err(error) => failed(reason(&error)),
        }
    }

    /// A regular file or an executable, as Git writes it: the old file (what the proof saw, looked at once more) is
    /// removed, the new one is created at its own name (`create_new`: a file somebody made in between is never
    /// replaced) and written, and its stat is taken from the open handle. No temporary file and no rename.
    ///
    /// What is done first, while the old file is untouched: the blob is read and converted (a failure there changes
    /// nothing). A disk that is full at the create or the write leaves the old file gone, as Git does, and says so; what
    /// was written of the new one goes again ([`Worker::take_back`]), so that the next try finds nothing in its way.
    fn write_in_place(&self, job: &Job, path: &Path, id: Oid, mode: u32) -> Outcome {
        // (the blob's bytes are read in place, copied only where the conversion changes them)
        let blob = match self.odb().map(|odb| super::find_blob(odb, id)) {
            Ok(Ok(blob)) => blob,
            Ok(Err(error)) => return self.no_content(job, id, &error),
            Err(text) => return Outcome::Failed(format!("{} was not written ({text})", job.path)),
        };
        let plan = job.plan.unwrap_or(Plan::UNTOUCHED);
        let content = self.prepared.converter.to_worktree(plan, blob.data(), id);
        // the second look: the target is what the proof saw, or it stays (the kind from the metadata's own attributes);
        // made on a handle that also deletes it, so what is deleted is what was looked at
        let (now, meta, held) = match self.look_at_held(job, path) {
            _ if self.prepared.first_checkout => (MISSING, None, None),
            Some(looked) => looked,
            None => second_look(path),
        };
        if !self.is_as_seen(&now, job, path) {
            // a folder that the proof saw (its files were removed, it may be gone or left empty) is not a change
            let folder_went = job.seen.kind == Kind::Dir && matches!(now.kind, Kind::Dir | Kind::Missing);
            if !folder_went {
                return Outcome::Kept(format!(
                    "{} changed while {} and was left as it is; it shows as changed",
                    job.path, self.prepared.during
                ));
            }
        }
        let removed_old = matches!(now.kind, Kind::File | Kind::Link);
        if removed_old {
            if let Err(error) = delete_seen(held, path, meta.as_ref()) {
                return Outcome::Failed(format!(
                    "{} was not written ({}); it shows as changed",
                    job.path,
                    reason(&error)
                ));
            }
        } else {
            drop(held);
        }
        if now.kind == Kind::Dir && remove_empty_tree(path).is_err() {
            return Outcome::Failed(format!("{} is a folder with files in it and was not replaced", job.path));
        }
        let gone_note = if removed_old { "; the old file is gone" } else { "" };
        let shows = self.prepared.shows();
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(if mode & 0o100 != 0 { 0o777 } else { 0o666 });
        }
        if let Err(error) = super::failpoint(&format!("worktree:create:{}", job.path)) {
            return Outcome::Failed(format!("{} was not written ({}){gone_note}{shows}", job.path, reason(&error)));
        }
        let created = create_after_delete(path, &options, self.prepared.first_checkout);
        let mut file = match created {
            Ok(file) => {
                Made::file(self.made, path);
                file
            }
            // somebody made a file here between the delete (or the proof) and the create: it is theirs and stays
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return self.in_the_way(job),
            Err(error) if self.prepared.first_checkout && taken(&error, path) => return self.in_the_way(job),
            Err(error) if disk_full(&error) => return Outcome::Full(format!("{}{gone_note}", reason(&error))),
            Err(error) => {
                return Outcome::Failed(format!("{} was not written ({}){gone_note}{shows}", job.path, reason(&error)));
            }
        };
        let mut result = fill(&mut file, job, &content);
        // (the open handle's: by its name it could be somebody else's file)
        let written = file.metadata();
        // a file that could not be finished goes again, while it is open: its number cannot be given to another file
        let mut taken_back = result.is_err().then(|| self.take_back(job, path, &content, written.as_ref().ok(), false));
        let closed = crate::written::close(file, path);
        if let (Ok(()), Err(error)) = (&result, closed) {
            taken_back = Some(self.take_back(job, path, &content, written.as_ref().ok(), true));
            result = Err(error);
        }
        if let (Ok(meta), None | Some(Err(_))) = (&written, &taken_back) {
            Made::left(self.made, path, meta);
        }
        if let Err(error) = result {
            let (still_there, shows) = match taken_back {
                Some(Err(text)) => (text, shows),
                _ if self.prepared.first_checkout => (String::new(), ""),
                _ => (String::new(), "; it shows as deleted"),
            };
            return if disk_full(&error) {
                Outcome::Full(format!("{}{gone_note}{still_there}", reason(&error)))
            } else {
                Outcome::Failed(format!(
                    "{} was not written completely ({}){gone_note}{still_there}{shows}",
                    job.path,
                    reason(&error)
                ))
            };
        }
        match written {
            Ok(meta) if meta.len() == content.len() as u64 => {
                let entry = entry_from(&job.path, mode, id, Some(&stat_of(&meta)));
                match written_as(&content, matches!(content, Cow::Borrowed(_)), blob.data(), plan) {
                    Some(how) => Outcome::WroteAs(entry, how),
                    None => Outcome::Wrote(entry),
                }
            }
            _ => Outcome::WroteUntrusted(entry_from(&job.path, mode, id, None)),
        }
    }

    /// A Git LFS file: its content is written under a temporary name in the same folder and is whole, checked and closed
    /// before the old file goes. The new one then takes the name only while it is free.
    fn write_large(&self, source: &Source, job: &Job, path: &Path, id: Oid, mode: u32) -> Outcome {
        let changed = || {
            Outcome::Kept(format!(
                "{} changed while {} and was left as it is; it shows as changed",
                job.path, self.prepared.during
            ))
        };
        // a folder that the proof saw (its files were removed, it may be gone or left empty) is not a change
        let is_as_seen = |now: &Seen| {
            self.is_as_seen(now, job, path)
                || job.seen.kind == Kind::Dir && matches!(now.kind, Kind::Dir | Kind::Missing)
        };
        let first = self.prepared.first_checkout;
        if !first && !is_as_seen(&see(path)) {
            return changed();
        }
        let shows = self.prepared.shows();
        let temporary = path.with_file_name(temp_name_for(std::process::id(), &job.path));
        // (the name is ours: made by nobody else, and taken away by nobody else)
        let gives_up = |error: &std::io::Error, note: &str| {
            let _ = std::fs::remove_file(&temporary);
            if crate::lfs::store::was_cancelled(error) {
                Outcome::Cancelled
            } else if crate::lfs::store::has_changed(error) {
                Outcome::ObjectChanged(job.path.clone())
            } else if disk_full(error) {
                Outcome::Full(format!("{}{note}", reason(error)))
            } else {
                Outcome::Failed(format!("{} was not written ({}){note}{shows}", job.path, reason(error)))
            }
        };
        let written = match self.write_beside(source, job, &temporary, mode) {
            Ok(written) => written,
            Err((made, error)) => {
                return if made {
                    gives_up(&error, "")
                } else if disk_full(&error) {
                    Outcome::Full(reason(&error))
                } else {
                    Outcome::Failed(format!("{} was not written ({}){shows}", job.path, reason(&error)))
                };
            }
        };
        // the second look and the delete on one handle (see `write_in_place_with`)
        let (now, meta, held) = match self.look_at_held(job, path) {
            _ if first => (MISSING, None, None),
            Some(looked) => looked,
            None => second_look(path),
        };
        if !first && !is_as_seen(&now) {
            let _ = std::fs::remove_file(&temporary);
            return changed();
        }
        let removes_old = matches!(now.kind, Kind::File | Kind::Link);
        if removes_old {
            if let Err(error) = delete_seen(held, path, meta.as_ref()) {
                return gives_up(&error, "");
            }
        } else {
            drop(held);
        }
        if now.kind == Kind::Dir && remove_empty_tree(path).is_err() {
            let _ = std::fs::remove_file(&temporary);
            return Outcome::Failed(format!("{} is a folder with files in it and was not replaced", job.path));
        }
        let placed = super::failpoint(&format!("worktree:place:{}", job.path))
            .and_then(|()| super::large_file::move_to_free_name(&temporary, path));
        if let Err(error) = placed {
            if taken(&error, path) {
                let _ = std::fs::remove_file(&temporary);
                return self.in_the_way(job);
            }
            return gives_up(&error, if removes_old { "; the old file is gone" } else { "" });
        }
        Made::file(self.made, path);
        // The rename changes one of the times. Everything else must be the written file's: it could have been saved since
        let same = |after: &Stat| {
            let before = stat_of(&written);
            *after == Stat { ctime: after.ctime, ..before }
        };
        match std::fs::symlink_metadata(path) {
            Ok(after) if same(&stat_of(&after)) => {
                Made::left(self.made, path, &after);
                Outcome::Wrote(entry_from(&job.path, mode, id, Some(&stat_of(&after))))
            }
            _ => Outcome::WroteUntrusted(entry_from(&job.path, mode, id, None)),
        }
    }

    /// The content of `source` in the new file `temporary`, and what that file is like. Err: whether it was made, and why
    /// it is not whole.
    fn write_beside(
        &self,
        source: &Source,
        job: &Job,
        temporary: &Path,
        mode: u32,
    ) -> std::result::Result<std::fs::Metadata, (bool, std::io::Error)> {
        super::failpoint(&format!("worktree:create:{}", job.path)).map_err(|error| (false, error))?;
        // (which rights an executable file gets, only its making tells)
        if mode & 0o100 == 0
            && let Some(meta) = source.ahead.place(temporary, super::large_file::move_to_free_name)
        {
            return Ok(meta);
        }
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(if mode & 0o100 != 0 { 0o777 } else { 0o666 });
        }
        let mut file =
            super::lock_file::create_exclusive_with(temporary, |path| options.open(path)).map_err(|e| (false, e))?;
        let result = source.write_to(&mut file, &self.prepared.cancel);
        let written = file.metadata();
        let closed = crate::written::close(file, temporary);
        let meta = result.and(closed).and(written).map_err(|error| (true, error))?;
        if meta.len() == source.pointer.size {
            Ok(meta)
        } else {
            Err((true, std::io::Error::other("another program wrote to it meanwhile")))
        }
    }

    /// Removes the file at `path` that this very call created and could not finish: left there, it is an untracked file, or
    /// a changed one, that stops the next try of the same operation (test
    /// `a_move_whose_write_failed_goes_through_the_next_time`). `mine` is what its open handle said. A file that is not
    /// that one any more, or that somebody else has written to, stays; its content tells also what was written between our
    /// create and our write, which no time shows. The answer is the words for one that is left.
    fn take_back(
        &self,
        job: &Job,
        path: &Path,
        content: &[u8],
        mine: Option<&std::fs::Metadata>,
        closing: bool,
    ) -> Result<(), String> {
        // (a test puts another program's file here)
        let _ = super::failpoint_armed().then(|| super::failpoint(&format!("worktree:unfinished:{}", job.path)));
        let theirs = || Some("another program has changed it".to_string());
        let (first, read) = match (mine, see_with_metadata(path).1) {
            (Some(mine), Some(meta)) if is_the_file_made(mine, &meta, closing) => {
                (Some(meta), Some(holds_only_a_part_of(path, content)))
            }
            (_, meta) => (meta, None),
        };
        // the look that counts comes after the read, on the handle that deletes
        let (now, meta, held) = second_look(path);
        let why = match (&first, &meta, read) {
            _ if now.kind == Kind::Missing => None,
            (Some(first), Some(meta), Some(Ok(true))) if is_the_file_made(first, meta, false) => {
                delete_seen(held, path, Some(meta)).err().map(|error| reason(&error))
            }
            (_, _, Some(Err(error))) => Some(format!("it could not be read: {}", reason(&error))),
            (Some(_), Some(_), _) if mine.is_some() => theirs(),
            _ => Some("it could not be looked at".to_string()),
        };
        match why {
            None => {
                Made::undone(self.made, path);
                Ok(())
            }
            Some(why) => Err(format!(
                "; the unfinished file {} is still there ({why}): look at it and delete it before you try again",
                job.path
            )),
        }
    }

    /// Writes the content (or the link) to `temporary`; the metadata of what was made. The blob is read in place and
    /// copied only when the conversion changes it.
    fn make_temporary(
        &mut self,
        job: &Job,
        temporary: &Path,
        id: Oid,
        mode: u32,
    ) -> std::io::Result<std::fs::Metadata> {
        let other = |text: String| std::io::Error::other(text);
        let converter = self.prepared.converter;
        let symlinks = self.prepared.settings.symlinks;
        let root = self.prepared.workdir.clone();
        let odb = self.odb().map_err(other)?;
        let blob = super::find_blob(odb, id).map_err(|e| std::io::Error::other(e.message().to_string()))?;
        if mode == SYMLINK {
            return make_link(blob.data(), temporary, symlinks, &root);
        }
        let plan = job.plan.unwrap_or(Plan::UNTOUCHED);
        let content = converter.to_worktree(plan, blob.data(), id);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(if mode & 0o100 != 0 { 0o777 } else { 0o666 });
        }
        let file = super::lock_file::create_exclusive_with(temporary, |path| options.open(path))?;
        crate::written::finish(file, &content, temporary)?;
        std::fs::symlink_metadata(temporary)
    }
}

/// Writes `content` to the new `file`. (A test makes it fail as a full disk does, with a half of it written.)
fn fill(file: &mut std::fs::File, job: &Job, content: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if super::failpoint_armed() && super::failpoint(&format!("worktree:write:{}", job.path)).is_err() {
        file.write_all(&content[..content.len() / 2])?;
        return Err(std::io::Error::from_raw_os_error(if cfg!(windows) { 112 } else { 28 }));
    }
    file.write_all(content)
}

/// What a link must be made as on Windows, which needs to know whether it points to a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) enum LinkAs {
    File,
    Folder,
}

/// Decides it from the target's text and what `is_folder` says about the target (asked for a path below `base`, the
/// folder the link is in). A target that is absolute, rooted, has a drive or is a network path (`\\server\share`,
/// `//server/share`) is never looked at: Windows would contact that server, and may sign in to it.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn link_kind(target: &str, base: &Path, is_folder: impl Fn(&Path) -> bool) -> LinkAs {
    let text = target.replace('/', "\\");
    if text.starts_with('\\') || text.contains(':') {
        return LinkAs::File;
    }
    if is_folder(&base.join(&text)) { LinkAs::Folder } else { LinkAs::File }
}

/// A link target of the form `C:../x` (a drive and then no separator) is read by Windows against the current folder of
/// whichever process follows the link. Git for Windows resolves it when it makes the link, against the checkout, and
/// stores the absolute path; so does this: the checkout's root joined with what follows the drive, without `.` and `..`.
/// Only for the checkout's own drive; anything else is left as the branch has it.
#[doc(hidden)]
pub fn drive_relative_to_checkout(target: &str, root: &Path) -> Option<String> {
    let bytes = target.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || matches!(bytes[2], b'/' | b'\\') {
        return None;
    }
    let root_text = root.to_string_lossy().replace('\\', "/");
    let root_drive = root_text.as_bytes();
    if root_drive.len() < 2 || root_drive[1] != b':' || !root_drive[0].eq_ignore_ascii_case(&bytes[0]) {
        return None;
    }
    let mut parts: Vec<&str> = root_text[2..].split('/').filter(|p| !p.is_empty()).collect();
    for part in target[2..].split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    Some(format!("{}:/{}", &root_text[..1], parts.join("/")))
}

fn make_link(target_text: &[u8], temporary: &Path, symlinks: bool, root: &Path) -> std::io::Result<std::fs::Metadata> {
    #[cfg(not(windows))]
    let _ = root;
    if symlinks {
        // the target's bytes as they are, up to a NUL: Git gives them to the system the same way
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let end = target_text.iter().position(|byte| *byte == 0).unwrap_or(target_text.len());
            std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(&target_text[..end]), temporary)?;
        }
        #[cfg(windows)]
        {
            let text = std::str::from_utf8(target_text)
                .map_err(|_| std::io::Error::other("the link's target is not text".to_string()))?;
            // Windows resolves a link's target only with backslashes in it; Git writes it that way too
            let absolute = drive_relative_to_checkout(text, root);
            let text = absolute.as_deref().unwrap_or(text);
            let text_here = text.replace('/', "\\");
            let base = temporary.parent().unwrap_or(Path::new(""));
            let is_folder = |goal: &Path| crate::inside::stands_at(root, goal) == crate::inside::Stands::Folder;
            match link_kind(text, base, is_folder) {
                LinkAs::Folder => std::os::windows::fs::symlink_dir(&text_here, temporary)?,
                LinkAs::File => std::os::windows::fs::symlink_file(&text_here, temporary)?,
            }
        }
    } else {
        crate::written::write(temporary, target_text)?;
    }
    std::fs::symlink_metadata(temporary)
}

fn rel(workdir: &Path, path: &Path) -> String {
    path.strip_prefix(workdir).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

/// Whether `now` is the file that `mine` was read from when this move had it open, and holds nothing of somebody else.
/// `closing` says that its close failed: that may have cut the file off, and nothing but its identity and a size that did
/// not grow can be asked.
fn is_the_file_made(mine: &std::fs::Metadata, now: &std::fs::Metadata, closing: bool) -> bool {
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt;
        (mine.dev(), mine.ino()) == (now.dev(), now.ino())
    };
    // (Windows tells the number of an open file only; its size and times below must be the same)
    #[cfg(not(unix))]
    let same = true;
    // (the change time moves also when somebody puts the other times back after an edit)
    #[cfg(unix)]
    let untouched = {
        use std::os::unix::fs::MetadataExt;
        (mine.ctime(), mine.ctime_nsec()) == (now.ctime(), now.ctime_nsec())
    };
    #[cfg(not(unix))]
    let untouched = true;
    let unchanged = untouched && now.len() == mine.len() && now.modified().ok() == mine.modified().ok();
    now.is_file()
        && same
        && mine.created().ok() == now.created().ok()
        && (unchanged || (cfg!(unix) && closing && now.len() <= mine.len()))
}

/// Whether the file at `path` holds the beginning of `content` and nothing else.
fn holds_only_a_part_of(path: &Path, content: &[u8]) -> std::io::Result<bool> {
    use std::io::Read;
    let mut found = Vec::new();
    crate::plain_file::open(path)?.take(content.len() as u64 + 1).read_to_end(&mut found)?;
    Ok(content.starts_with(&found))
}

/// Removes a folder that holds only empty folders; refuses, and changes nothing, when a file is in it.
pub(super) fn remove_empty_tree(path: &Path) -> std::io::Result<()> {
    // each folder before those in it
    let mut folders = vec![path.to_path_buf()];
    let mut looked_into = 0;
    while let Some(folder) = folders.get(looked_into) {
        let mut below = Vec::new();
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            let meta = std::fs::symlink_metadata(entry.path())?;
            if !meta.is_dir() || is_link(&meta) {
                return Err(std::io::Error::other("not empty"));
            }
            below.push(entry.path());
        }
        folders.append(&mut below);
        looked_into += 1;
    }
    folders.iter().rev().try_for_each(std::fs::remove_dir)
}

// ---------------------------------------------------------------------------------------------- parallel run

thread_local! {
    /// A measurement's number of workers for the moves, proofs and removals started on this thread.
    static WORKERS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// For a measurement: the moves, proofs and removals this thread starts use `count` workers, as a machine with that many
/// processors would (never more than there are items); `None` gives back the rule of [`parallel_sized`].
#[doc(hidden)]
pub fn set_workers(count: Option<usize>) {
    WORKERS.with(|cell| cell.set(count));
}

/// What starting the workers of one step and waiting for the last of them takes for each of them: about 3 ms on a busy
/// machine with 8 processors, more than all the work of a small switch.
pub(super) const A_WORKERS_PRICE: Duration = Duration::from_millis(3);

/// So long the calling thread works alone before it says what the rest will take.
const ALONE: Duration = Duration::from_millis(1);

/// Of files whose sizes are known, a worker for each so many bytes is worth its price on any disk.
const A_WORKERS_BYTES: u64 = 2 * 1024 * 1024;

/// A number of workers that is not a matter of the work.
pub(super) fn given_workers(items: usize) -> Option<usize> {
    // a failpoint hook belongs to this thread: the steps it names run here, in order
    if super::failpoint_armed() {
        return Some(1);
    }
    WORKERS.with(std::cell::Cell::get).map(|count| count.clamp(1, items.max(1)))
}

pub(super) fn most_workers(items: usize) -> usize {
    let cpus = std::thread::available_parallelism().map_or(2, |n| n.get());
    items.min(cpus).clamp(1, 8)
}

/// The most threads that delete files. On Windows two were as fast as four and eight or faster, with 1,000 and with 10,000
/// files, in many folders and in one (NTFS, a machine with 4 processors): the deletes of one disk wait for each other. Both ways
/// to remove files ask here, that of files that were proved and that of everything in a folder.
pub(super) fn most_removers(items: usize) -> usize {
    let most = most_workers(items);
    if cfg!(windows) { most.min(2) } else { most }
}

#[cfg(test)]
thread_local! {
    /// For a test: the threads that this thread asks for are not to be had.
    pub(super) static NO_THREADS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// How many workers this thread has started.
    static STARTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn new_worker() -> std::thread::Builder {
    let builder = std::thread::Builder::new();
    #[cfg(test)]
    if NO_THREADS.get() {
        return builder.stack_size(1 << 60);
    }
    builder
}

/// How many workers the items that are left pay for, when `done` of them took `took` and a worker costs `price`.
pub(super) fn worth(left: usize, done: usize, took: Duration, price: Duration) -> usize {
    if took < ALONE || done == 0 {
        return 1;
    }
    let rest = took.as_nanos() * left as u128 / done as u128;
    usize::try_from(rest / price.as_nanos().max(1)).unwrap_or(usize::MAX)
}

/// Runs `work` for every item on several threads and returns the answers in the order of the items.
pub(super) fn parallel<T: Sync, R: Send>(
    items: &[T],
    stop: &AtomicBool,
    work: impl Fn(&T) -> R + Sync,
) -> Vec<Option<R>> {
    parallel_with(items, stop, || (), |(), item| work(item))
}

/// The same, with a state of its own for each thread (`init` makes it when the thread starts).
pub(super) fn parallel_with<T: Sync, R: Send, S>(
    items: &[T],
    stop: &AtomicBool,
    init: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, &T) -> R + Sync,
) -> Vec<Option<R>> {
    parallel_ticking(items, stop, init, work, &|| {})
}

/// The same; the calling thread runs `tick` while the workers are busy (when one of them finishes a job, at the latest
/// 50 ms after it) and once more when they are done. While the work is the calling thread's, `tick` runs after each item.
pub(super) fn parallel_ticking<T: Sync, R: Send, S>(
    items: &[T],
    stop: &AtomicBool,
    init: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, &T) -> R + Sync,
    tick: &dyn Fn(),
) -> Vec<Option<R>> {
    parallel_chunked(items, stop, init, work, tick, 1)
}

/// [`parallel_ticking`] where a worker takes `chunk` consecutive items at a time (the items of a move are in path
/// order, so a chunk is mostly whole folders: the worker's folder cache is hit, and two workers rarely make the same
/// folder).
pub(crate) fn parallel_chunked<T: Sync, R: Send, S>(
    items: &[T],
    stop: &AtomicBool,
    init: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, &T) -> R + Sync,
    tick: &dyn Fn(),
    chunk: usize,
) -> Vec<Option<R>> {
    parallel_sized(0, items, stop, init, work, tick, chunk)
}

/// [`parallel_chunked`] of items that read or write `bytes` together, as far as that is known (else 0).
///
/// How long an item takes is not known before: a look at a file takes microseconds, or milliseconds on a cold disk or over
/// a network. So the calling thread begins alone, and as soon as what it has done says that the rest pays for them it leaves
/// the rest to workers. A small move starts none. Where the sizes promise much work the workers start at once: the calling
/// thread could be busy with one large file while the others wait.
#[allow(clippy::too_many_arguments)]
pub(crate) fn parallel_sized<T: Sync, R: Send, S>(
    bytes: u64,
    items: &[T],
    stop: &AtomicBool,
    init: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, &T) -> R + Sync,
    tick: &dyn Fn(),
    chunk: usize,
) -> Vec<Option<R>> {
    parallel_lent(bytes, items, stop, None, init, work, tick, chunk)
}

/// [`parallel_chunked`] of deletes ([`most_removers`]).
#[cfg(windows)]
pub(super) fn parallel_removal<T: Sync, R: Send, S>(
    items: &[T],
    stop: &AtomicBool,
    init: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, &T) -> R + Sync,
    tick: &dyn Fn(),
    chunk: usize,
) -> Vec<Option<R>> {
    parallel_up_to(most_removers(items.len()), 0, items, stop, None, init, work, tick, chunk)
}

/// [`parallel_chunked`] of objects that are asked for beside a proof, which has threads of its own.
pub(crate) fn parallel_beside<T: Sync, R: Send, S>(
    items: &[T],
    init: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, &T) -> R + Sync,
) -> Vec<Option<R>> {
    let most = most_workers(items.len()).min(2);
    parallel_up_to(most, 0, items, &AtomicBool::new(false), None, init, work, &|| {}, 64)
}

/// [`parallel_sized`] where the calling thread begins with what the caller has already (`lent`) and makes its own (`init`)
/// only when the work looks as if it would pay for threads: they each need one, and its price is known only then.
///
/// A thread that is not to be had is done without: those that are there do its part, or the calling thread does. A panic
/// of a worker goes on in the calling thread, as if there were one thread.
#[allow(clippy::too_many_arguments)]
pub(crate) fn parallel_lent<T: Sync, R: Send, S>(
    bytes: u64,
    items: &[T],
    stop: &AtomicBool,
    lent: Option<S>,
    init: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, &T) -> R + Sync,
    tick: &dyn Fn(),
    chunk: usize,
) -> Vec<Option<R>> {
    parallel_up_to(most_workers(items.len()), bytes, items, stop, lent, init, work, tick, chunk)
}

/// [`parallel_lent`] with `most` threads at most.
#[allow(clippy::too_many_arguments)]
fn parallel_up_to<T: Sync, R: Send, S>(
    most: usize,
    bytes: u64,
    items: &[T],
    stop: &AtomicBool,
    mut lent: Option<S>,
    init: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, &T) -> R + Sync,
    tick: &dyn Fn(),
    chunk: usize,
) -> Vec<Option<R>> {
    if items.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Option<R>> = Vec::with_capacity(items.len());
    out.resize_with(items.len(), || None);
    let given = given_workers(items.len());
    let mut workers =
        given.unwrap_or_else(|| usize::try_from(bytes / A_WORKERS_BYTES).unwrap_or(usize::MAX).clamp(1, most));
    let mut first_left = 0;
    if workers <= 1 {
        let begun = Instant::now();
        let mut is_lent = lent.is_some();
        let mut state = lent.take().unwrap_or_else(&init);
        let started = Instant::now();
        let mut price = A_WORKERS_PRICE + (started - begun);
        let mut waited = Duration::ZERO;
        for (at, item) in items.iter().enumerate() {
            if stop.load(Ordering::Relaxed) {
                return out;
            }
            out[at] = Some(work(&mut state, item));
            tick();
            first_left = at + 1;
            let left = items.len() - first_left;
            if given.is_none() && left > 1 {
                let taken = started.elapsed() - waited;
                workers = worth(left, first_left, taken, price).min(left).min(most);
                if workers > 1 && is_lent {
                    let begun = Instant::now();
                    state = init();
                    is_lent = false;
                    waited = begun.elapsed();
                    price += waited;
                    workers = worth(left, first_left, taken, price).min(left).min(most);
                }
                if workers > 1 {
                    break;
                }
            }
        }
        if first_left == items.len() {
            return out;
        }
    }
    // (a worker that has a large file keeps few others waiting behind it)
    let chunk = chunk.min((items.len() - first_left) / (workers * 4)).max(1);
    let next = AtomicUsize::new(first_left);
    let run = |next: &AtomicUsize, tick: &dyn Fn()| -> Vec<(usize, R)> {
        let mut state = init();
        let mut done = Vec::new();
        loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let first = next.fetch_add(chunk, Ordering::Relaxed);
            if first >= items.len() {
                break;
            }
            let end = (first + chunk).min(items.len());
            for (offset, item) in items[first..end].iter().enumerate() {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                done.push((first + offset, work(&mut state, item)));
                tick();
            }
        }
        done
    };
    let caller = std::thread::current();
    let busy = AtomicUsize::new(workers);
    std::thread::scope(|scope| {
        let work_beside = || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&next, &|| {})));
            busy.fetch_sub(1, Ordering::SeqCst);
            caller.unpark();
            done.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        };
        let handles: Vec<_> = (0..workers).map_while(|_| new_worker().spawn_scoped(scope, work_beside).ok()).collect();
        busy.fetch_sub(workers - handles.len(), Ordering::SeqCst);
        #[cfg(test)]
        STARTED.set(STARTED.get() + handles.len());
        let mut answers = Vec::new();
        if handles.is_empty() {
            answers = run(&next, tick);
        }
        while busy.load(Ordering::SeqCst) > 0 {
            std::thread::park_timeout(std::time::Duration::from_millis(50));
            tick();
        }
        tick();
        for handle in handles {
            answers.extend(handle.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
        }
        for (at, answer) in answers {
            out[at] = Some(answer);
        }
    });
    out
}

// -------------------------------------------------------------------------------------------------------- apply

/// How many consecutive files (mostly of one folder) a writer takes at a time.
const WRITE_CHUNK: usize = 32;

/// Files above this size are written one at a time.
pub(super) const LARGE_FILE: u64 = 16 * 1024 * 1024;

/// The path `target` names when read from the folder of the link at `link` (both with `/`), without `.` and `..`.
fn resolve_link(link: &str, target: &str) -> String {
    let mut parts: Vec<&str> = link.split('/').collect();
    parts.pop();
    for part in target.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// The links in an order in which a link comes after the links its target goes through (a link to a link, or to a file
/// below a link to a folder). A cycle is written in the order given.
fn order_links<'a>(odb: Option<&Odb<'_>>, links: &[&'a Job]) -> Vec<&'a Job> {
    if links.len() < 2 || links.len() > 2000 {
        return links.to_vec();
    }
    let resolved: Vec<Option<String>> = links
        .iter()
        .map(|job| {
            let (id, _) = job.new?;
            let blob = super::find_blob(odb?, id).ok()?;
            let text = std::str::from_utf8(blob.data()).ok()?;
            Some(resolve_link(&job.path, text))
        })
        .collect();
    let through = |target: &str, link: &str| target == link || target.starts_with(&format!("{link}/"));
    let mut remaining: Vec<usize> = (0..links.len()).collect();
    let mut out: Vec<usize> = Vec::new();
    while !remaining.is_empty() {
        let (ready, waiting): (Vec<usize>, Vec<usize>) = remaining.iter().partition(|&&at| {
            !remaining.iter().any(|&other| {
                other != at && resolved[at].as_deref().is_some_and(|target| through(target, &links[other].path))
            })
        });
        if ready.is_empty() {
            out.extend(waiting);
            break;
        }
        out.extend(ready);
        remaining = waiting;
    }
    out.into_iter().map(|at| links[at]).collect()
}

/// Carries out the move of `token` in the working folder and in `index` (the locked copy), without saving the index.
/// Removals come first (then the folders they leave empty), then the writes. `repo` is the caller's own, from whose store this
/// thread reads the contents: a small move then opens nothing.
pub fn apply(token: Token, repo: &Repository, index: &mut Index) -> Result<Applied, Stopped> {
    apply_with_progress(token, repo, index, None)
}

/// [`apply`] that reports how far it is: with `progress` the counts `(finished, total)` of the jobs are reported from
/// the calling thread each time more of them are finished, and once at the start; nothing waits for a timer longer
/// than 50 ms.
pub fn apply_with_progress(
    token: Token,
    repo: &Repository,
    index: &mut Index,
    progress: Option<&dyn Fn(usize, usize)>,
) -> Result<Applied, Stopped> {
    apply_into(token, repo, index, progress, &Mutex::new(Made::default()))
}

/// [`apply`] that puts what it creates into `made` while it runs.
pub(crate) fn apply_recording(
    token: Token,
    repo: &Repository,
    index: &mut Index,
    made: &MadeList,
) -> Result<Applied, Stopped> {
    apply_into(token, repo, index, None, &made.0)
}

fn apply_into(
    token: Token,
    repo: &Repository,
    index: &mut Index,
    progress: Option<&dyn Fn(usize, usize)>,
    made: &Mutex<Made>,
) -> Result<Applied, Stopped> {
    let finished = AtomicUsize::new(0);
    let total = token.0.jobs.len();
    let last = AtomicUsize::new(usize::MAX);
    let tick = || {
        if let Some(report) = progress {
            let now = finished.load(Ordering::Relaxed).min(total);
            if last.swap(now, Ordering::Relaxed) != now {
                report(now, total);
            }
        }
    };
    tick();
    // The record is for a move that stopped with something already changed (a later try accepts the files it wrote). A
    // stop where nothing was changed has nothing to be recorded, so the record this try made goes again; one an
    // earlier try left stays, since its files are still there.
    let git_dir = token.0.git_dir.clone();
    let had_record = git_dir.join(RECORD).exists() && !(token.0.told == Told::Other && is_of_switch(&git_dir));
    let result = apply_counting(token, repo, index, &finished, &tick, made);
    if matches!(&result, Err(stopped) if !stopped.changed) && !had_record {
        forget_record(&git_dir);
    }
    result
}

/// Those of `entries` that are of files in `written`.
fn whole(mut entries: Vec<IndexEntry>, written: &[Vec<u8>]) -> Box<[IndexEntry]> {
    let written: HashSet<&[u8]> = written.iter().map(Vec::as_slice).collect();
    entries.retain(|entry| written.contains(entry.path.as_slice()));
    entries.into_boxed_slice()
}

fn apply_counting(
    token: Token,
    repo: &Repository,
    index: &mut Index,
    finished: &AtomicUsize,
    tick: &dyn Fn(),
    made: &Mutex<Made>,
) -> Result<Applied, Stopped> {
    let prepared = token.0;
    let stop = AtomicBool::new(false);
    let stopped = |notices: Vec<String>, cause: String, changed: bool| {
        let Made { files, folders, .. } = Made::take(made);
        Stopped {
            notices,
            cause,
            changed,
            created: files,
            created_folders: folders,
            cancelled: false,
            disk_full: false,
            unreadable: false,
            written: Box::default(),
        }
    };
    let mut notices: Vec<String> = prepared.notices.clone();
    let mut changed = false;
    let writes: Vec<&Job> = prepared.jobs.iter().filter(|job| job.new.is_some()).collect();
    let removals: Vec<&Job> = prepared.jobs.iter().filter(|job| job.new.is_none()).collect();
    // the writer's own lock, whatever the proof said: a path that is not one plain name below another leaves, and so
    // does one that this system reads as another name (a trailing dot or space, `GIT~1`: a write or a delete by such a
    // name reaches Git's own folder or another file)
    if let Some(job) = prepared
        .jobs
        .iter()
        .find(|job| !path_rules::only_plain_components(&job.path) || path_rules::alias_problem(&job.path).is_some())
    {
        return Err(stopped(
            notices,
            format!("{} is not a plain name inside the working folder", job.path.escape_debug()),
            false,
        ));
    }
    // Under the locks, with the proof behind us: the temporary files of an earlier stopped move go now, not before (a
    // refusal deletes nothing)
    remove_stale_temps(&prepared.workdir, &prepared.stale_temps, index);
    let is_new = writes.iter().any(|job| !job.already)
        || (prepared.told != Told::Other && !(removals.is_empty() && prepared.outside.is_empty()));
    if !prepared.first_checkout
        && is_new
        && let Err(error) = save_record(&prepared, &writes, &removals)
    {
        return Err(stopped(
            notices,
            format!("the record of the files to write could not be saved ({})", reason(&error)),
            false,
        ));
    }
    let make_worker = || Worker {
        prepared: &prepared,
        odb: std::cell::OnceCell::new(),
        finished,
        made,
        since_root_look: 0,
        checked: HashSet::new(),
        since_flush: 0,
        #[cfg(windows)]
        held: HeldFolder::default(),
    };
    // the worker of this thread
    let own_worker = || Worker { odb: repo.odb().ok().map_or_else(Default::default, Into::into), ..make_worker() };
    let injected = |name: &str, changed: bool, notices: Vec<String>| -> Result<(), Stopped> {
        super::failpoint(name).map_err(|error| stopped(notices, error.to_string(), changed))
    };

    // 1. removals
    injected("worktree:removals", changed, notices.clone())?;
    let replaced = |changed: bool, notices: Vec<String>| {
        stopped(
            notices,
            format!(
                "the folder was replaced by another one while {}; what was removed before this was noticed is gone",
                prepared.during
            ),
            changed,
        )
    };
    if !prepared.root_holds() {
        return Err(replaced(changed, notices));
    }
    let folders = by_folder(&removals);
    let answers = parallel_up_to(
        most_removers(removals.len()),
        0,
        &folders,
        &stop,
        Some(own_worker()),
        make_worker,
        |worker, jobs| {
            let mut outcomes = Vec::with_capacity(jobs.len());
            for job in jobs.iter() {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let outcome = worker.remove(job);
                if matches!(outcome, Outcome::Full(_) | Outcome::Replaced) {
                    stop.store(true, Ordering::Relaxed);
                }
                outcomes.push(outcome);
            }
            outcomes
        },
        tick,
        1,
    );
    let answers = folders.iter().zip(answers).flat_map(|(jobs, outcomes)| {
        let mut outcomes = outcomes.unwrap_or_default().into_iter();
        jobs.iter().map(move |_| outcomes.next()).collect::<Vec<_>>()
    });
    let mut removed_paths: Vec<&str> = Vec::new();
    let mut dropped: Vec<&str> = Vec::new();
    let mut full: Option<String> = None;
    let mut swapped = false;
    for (job, answer) in removals.iter().zip(answers) {
        match answer {
            Some(Outcome::Replaced) => swapped = true,
            Some(Outcome::Removed) => {
                changed = true;
                removed_paths.push(&job.path);
                dropped.push(&job.path);
            }
            Some(Outcome::Kept(text)) | Some(Outcome::Failed(text)) => {
                notices.push(text);
                dropped.push(&job.path);
            }
            Some(Outcome::Full(text)) => full = Some(text),
            _ => {}
        }
    }
    if swapped {
        return Err(replaced(changed, notices));
    }
    // the folders the removals left empty
    let mut folders: Vec<String> = Vec::new();
    for path in removed_paths.iter().filter(|_| !prepared.keeps_emptied_folders) {
        let mut end = path.len();
        while let Some(at) = path[..end].rfind('/') {
            folders.push(path[..at].to_string());
            end = at;
        }
    }
    // the deepest first, and each one once
    folders.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    folders.dedup();
    for folder in folders {
        let full_path = prepared.workdir.join(&folder);
        // only a real folder; never through a link
        if see(&full_path).kind == Kind::Dir {
            let _ = std::fs::remove_dir(&full_path);
        }
    }
    if let Some(cause) = full {
        return Err(Stopped { disk_full: true, ..stopped(notices, format!("the disk is full ({cause})"), changed) });
    }

    // 2. writes: the files first (the small ones by several workers, the large ones one at a time: each worker holds a
    // whole file and its converted copy), then the links, which Windows must make as links to a file or to a folder
    // and can only decide once the targets are there, a link to another link last
    injected("worktree:writes", changed, notices.clone())?;
    if !prepared.root_holds() {
        return Err(replaced(changed, notices));
    }
    // Of names that differ only in capitals the disk may hold only one: the write Git would end with is made here with
    // the others, the ones it takes the place of wait until everything else is there. So no two writes meet, and which
    // file stays does not depend on which worker came first. A folder spelled in several ways is made first, as Git
    // spells it.
    let clashes = find_clashes(&writes, prepared.first_checkout);
    if !clashes.folders.is_empty() {
        let mut worker = own_worker();
        for folder in &clashes.folders {
            // what stands in the way is said by the writes below it
            let _ = worker.parent(&format!("{folder}/-"));
        }
    }
    let placed = writes.iter().copied().enumerate().filter(|(at, _)| !clashes.lost.contains_key(at));
    let (links, files): (Vec<&Job>, Vec<&Job>) =
        placed.map(|(_, job)| job).partition(|job| job.new.is_some_and(|(_, mode)| mode == SYMLINK));
    let (large, small): (Vec<&Job>, Vec<&Job>) = files.into_iter().partition(|job| job.size > LARGE_FILE);
    let run = |group: &[&Job]| -> Vec<(usize, Option<Outcome>)> {
        let answers = parallel_lent(
            group.iter().map(|job| job.size).sum(),
            group,
            &stop,
            Some(own_worker()),
            make_worker,
            |worker, job| {
                let outcome = worker.write(job);
                if outcome.ends_writing() {
                    stop.store(true, Ordering::Relaxed);
                }
                outcome
            },
            tick,
            WRITE_CHUNK,
        );
        answers.into_iter().enumerate().collect()
    };
    let mut done: Vec<(&Job, Option<Outcome>)> = Vec::new();
    for (job, (_, answer)) in small.iter().zip(run(&small)) {
        done.push((job, answer));
    }
    if !stop.load(Ordering::Relaxed) {
        // one worker at a time: `parallel_with` over a single item runs on the calling thread
        for job in &large {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let mut worker = own_worker();
            let outcome = worker.write(job);
            if outcome.ends_writing() {
                stop.store(true, Ordering::Relaxed);
            }
            done.push((job, Some(outcome)));
            tick();
        }
    }
    if !stop.load(Ordering::Relaxed) {
        let ordered = order_links(repo.odb().ok().as_ref(), &links);
        // links are written in order on Windows
        if cfg!(windows) {
            let mut worker = own_worker();
            for job in &ordered {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let outcome = worker.write(job);
                if outcome.ends_writing() {
                    stop.store(true, Ordering::Relaxed);
                }
                done.push((job, Some(outcome)));
                tick();
            }
        } else {
            for (job, (_, answer)) in ordered.iter().zip(run(&ordered)) {
                done.push((job, answer));
            }
        }
    }
    // the writes whose place another one took: on a disk that ignores capitals they stay out, as with Git
    let mut worker = own_worker();
    let mut clashed: Vec<String> = Vec::new();
    // those of them that Git's clone writes before it replaces them (the other name comes later in the index)
    let mut replaced: HashSet<&str> = HashSet::new();
    for (at, lost) in &clashes.lost {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let job = writes[*at];
        let outcome = if lost.is_real(&prepared.workdir) {
            finished.fetch_add(1, Ordering::Relaxed);
            clashed.push(job.path.clone());
            if prepared.first_checkout && job.path < lost.taker {
                replaced.insert(&job.path);
            }
            Outcome::Kept(lost.reason(&job.path))
        } else {
            worker.write(job)
        };
        if outcome.ends_writing() {
            stop.store(true, Ordering::Relaxed);
        }
        done.push((job, Some(outcome)));
        tick();
    }
    if done.iter().any(|(_, answer)| matches!(answer, Some(Outcome::Full(_) | Outcome::Failed(_)))) {
        Made::remove_empty_folders(made);
    }
    let mut entries: Vec<IndexEntry> = Vec::new();
    let mut written: Vec<Vec<u8>> = Vec::new();
    let mut written_as = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    let mut object_changed = None;
    let mut unreadable = None;
    let cancelled = done.iter().any(|(_, answer)| matches!(answer, Some(Outcome::Cancelled)));
    // (a file that is left as it is was not changed; a write that failed may have taken the old one)
    changed |= done.iter().any(|(_, answer)| {
        !matches!(
            answer,
            None | Some(Outcome::Kept(_) | Outcome::Cancelled | Outcome::ObjectChanged(_) | Outcome::Unreadable(_))
        )
    });
    let left_out: HashSet<&str> = clashed.iter().map(String::as_str).collect();
    for (job, answer) in done {
        match answer {
            // the caller words these itself; the entries are as below
            Some(Outcome::Failed(text)) if prepared.first_checkout => {
                failed.push(text);
                let (id, mode) = job.new.expect("a write has a target");
                entries.push(entry_from(&job.path, mode, id, None));
            }
            Some(Outcome::Kept(_)) if prepared.first_checkout && left_out.contains(job.path.as_str()) => {
                let (id, mode) = job.new.expect("a write has a target");
                let mut entry = entry_from(&job.path, mode, id, None);
                if replaced.contains(job.path.as_str()) {
                    entry.file_size = written_size(&prepared, repo.odb().ok().as_ref(), job);
                }
                entries.push(entry);
            }
            Some(Outcome::WroteAs(entry, how)) => {
                written_as.push(Some(how));
                written.push(entry.path.clone());
                entries.push(entry);
            }
            Some(Outcome::Wrote(entry)) => {
                written_as.push(None);
                written.push(entry.path.clone());
                entries.push(entry);
            }
            Some(Outcome::WroteUntrusted(entry)) => {
                notices.push(format!(
                    "{} was saved by another program while it was written; it shows as changed",
                    job.path
                ));
                entries.push(entry);
            }
            Some(Outcome::Kept(text)) | Some(Outcome::Failed(text)) => {
                notices.push(text);
                // the entry is the target's, its stat can never match: the file shows as changed (or as deleted)
                let (id, mode) = job.new.expect("a write has a target");
                entries.push(entry_from(&job.path, mode, id, None));
            }
            Some(Outcome::Full(text)) => full = Some(text),
            Some(Outcome::ObjectChanged(path)) => object_changed = Some(path),
            Some(Outcome::Unreadable(cause)) => unreadable = Some(cause),
            Some(Outcome::Removed | Outcome::Replaced | Outcome::Cancelled) | None => {}
        }
    }
    debug_assert_eq!(written.len(), written_as.len());
    if cfg!(windows) {
        for (at, lost) in clashes.lost.iter().filter(|(at, _)| replaced.contains(writes[**at].path.as_str())) {
            if let Some(taker) = writes.iter().find(|job| job.path == lost.taker && same_file(job, writes[*at])) {
                share_stat(&mut entries, &writes[*at].path, &taker.path);
            }
        }
    }
    let notes = !prepared.first_checkout && prepared.told != Told::Back;
    if notes && (full.is_some() || cancelled || entries.len() < writes.len()) {
        record_written(&prepared.git_dir, &written);
    }
    if let Some(cause) = full {
        return Err(Stopped {
            disk_full: true,
            written: whole(entries, &written),
            ..stopped(notices, format!("the disk is full ({cause})"), true)
        });
    }
    if cancelled || object_changed.is_some() || unreadable.is_some() {
        let object_changed = object_changed
            .map(|path| format!("the content of {path} in .git/lfs was changed after it had been checked"));
        let damaged = object_changed.is_none() && unreadable.is_some();
        let cause = object_changed.or(unreadable).unwrap_or_else(|| "it was cancelled".to_string());
        let stopped = stopped(notices, cause, changed);
        if !changed {
            // the folders for the files that did not come
            for folder in stopped.created_folders.iter().rev() {
                let _ = std::fs::remove_dir(folder);
            }
        }
        return Err(Stopped { cancelled, unreadable: damaged, written: whole(entries, &written), ..stopped });
    }
    if entries.len() < writes.len() {
        return Err(Stopped {
            written: whole(entries, &written),
            ..stopped(notices, "the move was stopped".to_string(), true)
        });
    }

    injected("worktree:index", true, notices.clone()).inspect_err(|_| {
        if notes {
            record_written(&prepared.git_dir, &written);
        }
    })?;
    if prepared.first_checkout {
        let Made { files, folders, .. } = Made::take(made);
        return Ok(Applied {
            notices,
            written,
            written_as,
            created: files,
            created_folders: folders,
            entries,
            failed,
            clashed,
        });
    }
    // 3. the index: removals first (the entries that had the skip-worktree flag are noted before they go)
    let old_skip: HashMap<&str, ()> = writes
        .iter()
        .filter(|job| {
            super::checkout_guards::exact_entry(index, &job.path)
                .is_some_and(|entry| entry.flags_extended & SKIP_WORKTREE != 0)
        })
        .map(|job| (job.path.as_str(), ()))
        .collect();
    // the old entries stay until the removals below; a path that is both removed and written keeps nothing, so that a file and a folder of one name never meet in it
    if prepared.leaves_the_index {
        dropped.clear();
        entries.clear();
    }
    for path in &dropped {
        let _ = index.remove(Path::new(path), 0);
    }
    for entry in &entries {
        // a replaced entry keeps Git's skip-worktree flag (and only that one: the others start again)
        let path = String::from_utf8_lossy(&entry.path).into_owned();
        let skip = old_skip.contains_key(path.as_str());
        let kept;
        let entry = if skip {
            kept = IndexEntry {
                ctime: entry.ctime,
                mtime: entry.mtime,
                dev: entry.dev,
                ino: entry.ino,
                mode: entry.mode,
                uid: entry.uid,
                gid: entry.gid,
                file_size: entry.file_size,
                id: entry.id,
                flags: entry.flags | EXTENDED,
                flags_extended: entry.flags_extended | SKIP_WORKTREE,
                path: entry.path.clone(),
            };
            &kept
        } else {
            entry
        };
        if let Err(error) = index.add(entry) {
            return Err(stopped(
                notices,
                format!(
                    "the index entry of {} could not be made ({})",
                    String::from_utf8_lossy(&entry.path),
                    error.message()
                ),
                true,
            ));
        }
    }
    let Made { files, folders, .. } = Made::take(made);
    Ok(Applied { notices, written, written_as, created: files, created_folders: folders, ..Applied::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// N6: a drive-relative target is resolved against the checkout, once, when the link is made.
    #[test]
    fn a_drive_relative_link_target_is_resolved_against_the_checkout() {
        let root = Path::new("C:/work/repo");
        assert_eq!(drive_relative_to_checkout("C:../x", root).as_deref(), Some("C:/work/x"));
        assert_eq!(drive_relative_to_checkout("c:sub\\y", root).as_deref(), Some("C:/work/repo/sub/y"));
        assert_eq!(drive_relative_to_checkout("C:../../..", root).as_deref(), Some("C:/"));
        for not_drive_relative in ["C:/abs", "C:\\abs", "D:x", "C:", "../x", "plain", "\\\\server\\share"] {
            assert_eq!(drive_relative_to_checkout(not_drive_relative, root), None, "{not_drive_relative}");
        }
    }

    #[test]
    fn a_link_is_a_folder_link_only_when_a_relative_target_is_a_folder() {
        let asked = std::cell::RefCell::new(Vec::new());
        let folder = |path: &Path| {
            asked.borrow_mut().push(path.to_path_buf());
            true
        };
        let base = Path::new("base");
        assert_eq!(link_kind("sub/dir", base, folder), LinkAs::Folder);
        assert_eq!(asked.borrow().len(), 1);
        for never_looked_at in
            ["\\\\server\\share\\x", "//server/share/x", "/rooted/x", "\\rooted\\x", "C:\\x", "c:/x", "D:rel"]
        {
            asked.borrow_mut().clear();
            assert_eq!(link_kind(never_looked_at, base, folder), LinkAs::File, "{never_looked_at}");
            assert!(asked.borrow().is_empty(), "{never_looked_at} must not be looked at");
        }
        assert_eq!(link_kind("sub/file", base, |_| false), LinkAs::File);
    }

    #[test]
    fn a_links_target_is_read_from_the_folder_the_link_is_in() {
        assert_eq!(resolve_link("a/b/l", "c/d"), "a/b/c/d");
        assert_eq!(resolve_link("a/b/l", "../c"), "a/c");
        assert_eq!(resolve_link("l", "./x\\y"), "x/y");
        assert_eq!(resolve_link("a/l", "../../x"), "x");
    }

    /// What `find_clashes` says of new files (`path`), submodules (`path@`) and links (`path>`): each lost path, its place and who has it,
    /// then the folders to make first.
    fn clashes_of(paths: &[&str], first_checkout: bool) -> (Vec<String>, Vec<String>) {
        let jobs = jobs_of(paths);
        let jobs: Vec<&Job> = jobs.iter().collect();
        let clashes = find_clashes(&jobs, first_checkout);
        let lost = clashes.lost.iter().map(|(at, l)| format!("{}: {}={}", jobs[*at].path, l.place, l.taker)).collect();
        (lost, clashes.folders)
    }

    fn jobs_of(paths: &[&str]) -> Vec<Job> {
        let mode = |path: &str| match path.as_bytes().last() {
            Some(b'@') => GITLINK,
            Some(b'>') => SYMLINK,
            _ => 0o100644,
        };
        paths
            .iter()
            .map(|path| Job {
                path: path.trim_end_matches(['@', '>']).to_string(),
                old: None,
                new: Some((Oid::ZERO_SHA1, mode(path))),
                seen: MISSING,
                plan: None,
                size: 0,
                already: false,
                lfs: None,
            })
            .collect()
    }

    #[test]
    fn the_last_of_the_clashing_names_in_the_index_keeps_the_place() {
        let none: [&str; 0] = [];
        let check = |paths: &[&str], lost: &[&str], folders: &[&str]| {
            assert_eq!(
                clashes_of(paths, false),
                (lost.iter().map(|t| t.to_string()).collect(), folders.iter().map(|t| t.to_string()).collect()),
                "{paths:?}"
            );
        };
        check(&["a", "b/c", "b/d", "e/f/g"], &none, &none);
        check(&["C.TXT", "c.txt"], &["C.TXT: C.TXT=c.txt"], &none);
        check(&["ABC", "Abc", "abc"], &["ABC: ABC=abc", "Abc: Abc=abc"], &none);
        check(&["A", "a/x"], &["A: A=a"], &none);
        check(&["B/x", "B/y", "b"], &["B/x: B=b", "B/y: B=b"], &none);
        check(&["D/x", "d/x", "d/y"], &["D/x: D/x=d/x"], &["D"]);
        check(&["D/x", "d/y"], &none, &["D"]);
        // a folder that goes and comes again; a file below it stays gone
        check(&["AB/x", "Ab", "aB/y"], &["AB/x: AB=aB", "Ab: Ab=aB"], &["aB"]);
        // a clash below a place that is itself taken
        check(&["P/X", "P/x", "p"], &["P/X: P=p", "P/x: P=p"], &none);
        check(&["\u{c9}.txt", "\u{e9}.txt"], &["\u{c9}.txt: \u{c9}.txt=\u{e9}.txt"], &none);
        // a submodule is content with a folder, and goes for a file
        check(&["S@", "s/x"], &none, &["S"]);
        check(&["S@", "s"], &["S: S=s"], &none);
        check(&["S", "s@"], &["S: S=s"], &none);
        check(&["D/x", "d>"], &["D/x: D=d"], &none);
    }

    /// Only of two names that differ in nothing else is it said that they differ in capitals.
    #[test]
    fn a_file_without_a_place_is_told_what_has_it() {
        let reason = |paths: &[&str], path: &str| {
            let jobs = jobs_of(paths);
            let jobs: Vec<&Job> = jobs.iter().collect();
            let clashes = find_clashes(&jobs, false);
            let at = jobs.iter().position(|job| job.path == path).unwrap();
            clashes.lost[&at].reason(path)
        };
        let capitals = "differs only in capitals from another path of the branch, and this disk holds only one of them; \
                        it was not written";
        assert_eq!(reason(&["C.TXT", "c.txt"], "C.TXT"), format!("C.TXT {capitals}"));
        assert_eq!(reason(&["A", "a/x"], "A"), format!("A {capitals}"));
        assert_eq!(reason(&["B/x", "b"], "B/x"), format!("B/x is in B, which {capitals}"));
        assert_eq!(reason(&["f", "f/x"], "f"), "f was not written (a folder is needed there)");
        assert_eq!(reason(&["a/f", "a/f/b/x"], "a/f"), "a/f was not written (a folder is needed there)");
        // (the file that is written last keeps the place, and that is the one in the folder: here it is the other way round)
        let lost = Lost { place: "f".into(), taker: "f".into() };
        assert_eq!(lost.reason("f/x"), "f/x was not written (f is a file where a folder is needed)");
        let other = "has the same name for this disk as another path of the branch; it was not written";
        // (`ß` sorts after `ss`, so that one keeps the place)
        assert_eq!(reason(&["mass", "ma\u{df}"], "mass"), format!("mass {other}"));
    }

    #[test]
    fn a_name_lost_to_the_same_file_has_that_files_stat() {
        let id = Oid::hash_object(git2::ObjectType::Blob, b"s").unwrap();
        let stat = |size| Stat { ctime: (5, 6), mtime: (7, 8), dev: 1, ino: 2, uid: 3, gid: 4, size };
        let lost = |size| IndexEntry { file_size: size, ..entry_from("SAME.txt", 0o100644, id, None) };
        for (size, seconds) in [(1, 7), (3, 0)] {
            let mut entries = vec![entry_from("same.txt", 0o100644, id, Some(&stat(1))), lost(size)];
            share_stat(&mut entries, "SAME.txt", "same.txt");
            assert_eq!((entries[1].path.as_slice(), entries[1].file_size), (b"SAME.txt".as_slice(), size));
            assert_eq!(entries[1].mtime.seconds(), seconds, "another size is another file");
        }
        let job = |mode, plan| Job {
            path: "a".into(),
            old: None,
            new: Some((id, mode)),
            seen: MISSING,
            plan,
            size: 1,
            already: false,
            lfs: None,
        };
        let plan = |ident| Some(Plan { ident, ..Plan::UNTOUCHED });
        assert!(same_file(&job(0o100644, plan(false)), &job(0o100644, plan(false))));
        assert!(!same_file(&job(0o100644, plan(false)), &job(0o100755, plan(false))));
        assert!(!same_file(&job(0o100644, plan(false)), &job(0o100644, plan(true))));
    }

    /// The one row in which Git's clone differs from its switch: a folder with files stays where a link comes after it.
    #[test]
    fn a_clone_keeps_a_folders_files_where_a_link_has_its_name() {
        let lost = |paths: &[&str]| clashes_of(paths, true).0;
        assert_eq!(lost(&["D/x", "D/y", "d>"]), ["d: d=D"]);
        assert_eq!(lost(&["D>", "d/x"]), ["D: D=d"]);
        assert_eq!(lost(&["D>", "d"]), ["D: D=d"]);
        assert_eq!(lost(&["G", "g>"]), ["G: G=g"]);
        assert_eq!(lost(&["B/x", "b"]), ["B/x: B=b"]);
    }
}

#[cfg(test)]
mod in_place_tests {
    use super::*;
    use std::io::Write;

    /// The rest has to pay for its workers, whatever one item is.
    #[test]
    fn workers_are_started_for_what_the_rest_takes() {
        let of = |left, done, micros| worth(left, done, Duration::from_micros(micros), A_WORKERS_PRICE);
        assert_eq!(of(10_000, 100, 999), 1, "too early to say");
        assert_eq!(of(200, 40, 1_000), 1, "small files: 25 microseconds each, 5 ms are left");
        assert_eq!(of(5_000, 40, 1_000), 41, "many of them");
        assert_eq!(of(899, 1, 5_000), 1498, "looks on a slow drive");
        assert_eq!(of(89, 1, 40_000), 1186, "large files");
        assert_eq!(worth(1_000, 1, Duration::from_millis(1), Duration::from_millis(500)), 2, "a dear beginning");
        assert!(most_workers(100_000) <= 8 && most_workers(3) <= 3 && most_workers(0) == 1);
    }

    /// Which threads did the items: `(the caller's items, how many others, the answers in order)`.
    fn who(bytes: u64, items: usize, one: Duration) -> (usize, usize, bool) {
        let numbers: Vec<usize> = (0..items).collect();
        let answers = parallel_sized(
            bytes,
            &numbers,
            &AtomicBool::new(false),
            || (),
            |(), number| {
                std::thread::sleep(one);
                (*number, std::thread::current().id())
            },
            &|| {},
            32,
        );
        let answers: Vec<_> = answers.into_iter().map(Option::unwrap).collect();
        let own = std::thread::current().id();
        let others: std::collections::HashSet<_> =
            answers.iter().map(|(_, thread)| *thread).filter(|thread| *thread != own).collect();
        let in_order = answers.iter().map(|(number, _)| *number).eq(0..items);
        (answers.iter().filter(|(_, thread)| *thread == own).count(), others.len(), in_order)
    }

    /// Ninety items that are not small, though they are few: the caller does the first and leaves the others.
    #[test]
    fn a_few_long_items_are_shared() {
        if most_workers(90) == 1 {
            return;
        }
        let (own, others, in_order) = who(0, 90, Duration::from_millis(5));
        assert!(in_order);
        assert!((1..90).contains(&own) && others > 1, "{own} by the caller, {others} workers");
        // sizes that promise much: nothing waits for the caller
        let (own, others, in_order) = who(90 * 10 * 1024 * 1024, 90, Duration::from_millis(1));
        assert!(in_order);
        assert!(own == 0 && others > 1, "{own} by the caller, {others} workers");
        assert_eq!(who(0, 0, Duration::ZERO), (0, 0, true));
        assert_eq!(who(1 << 30, 1, Duration::ZERO), (1, 0, true));
    }

    /// What the caller lends stays on its thread; short work makes nothing of its own, and no work makes nothing at all.
    #[test]
    fn what_is_lent_is_used_by_the_caller_alone() {
        use std::sync::atomic::AtomicUsize;
        let caller = std::thread::current().id();
        let run = |bytes, items: usize, one| {
            let made = AtomicUsize::new(0);
            let numbers: Vec<usize> = (0..items).collect();
            let answers = parallel_lent(
                bytes,
                &numbers,
                &AtomicBool::new(false),
                Some("lent"),
                || {
                    made.fetch_add(1, Ordering::Relaxed);
                    "own"
                },
                |state, _| {
                    std::thread::sleep(one);
                    (*state, std::thread::current().id())
                },
                &|| {},
                1,
            );
            let answers: Vec<_> = answers.into_iter().map(Option::unwrap).collect();
            assert!(answers.iter().all(|(state, thread)| *state == "own" || *thread == caller));
            (answers.iter().filter(|(state, _)| *state == "lent").count(), made.into_inner())
        };
        assert_eq!(run(0, 0, Duration::ZERO), (0, 0));
        assert_eq!(run(0, 5, Duration::ZERO), (5, 0));
        assert_eq!(run(1 << 30, 1, Duration::ZERO), (1, 0));
        if most_workers(90) > 1 {
            let (lent, made) = run(0, 90, Duration::from_millis(5));
            assert!((1..90).contains(&lent) && made > 2, "{lent} with what was lent, {made} made");
            assert_eq!(run(90 * 10 * 1024 * 1024, 90, Duration::from_millis(1)).0, 0);
        }
    }

    /// The files of a move, large ones or slow ones, have as many workers as the sizes and the time say.
    #[test]
    fn slow_work_has_its_workers_by_size_and_time() {
        let started = |run: &dyn Fn()| {
            STARTED.set(0);
            run();
            STARTED.get()
        };
        let slow = |items: usize, one| {
            let numbers: Vec<usize> = (0..items).collect();
            let work = |_: &mut (), _: &usize| std::thread::sleep(one);
            let sized = |bytes| {
                started(&|| drop(parallel_sized(bytes, &numbers, &AtomicBool::new(false), || (), work, &|| {}, 32)))
            };
            [0, 3 * A_WORKERS_BYTES, 1 << 40].map(sized)
        };
        // (one that would work alone starts none)
        let some = |workers: usize| if workers > 1 { workers } else { 0 };
        let (most, three) = (some(most_workers(90)), some(most_workers(3)));
        assert_eq!(slow(90, Duration::from_millis(5)), [most, three, most]);
        // (the first is done alone)
        let two = some(most_workers(2));
        assert_eq!(slow(3, Duration::from_millis(5)), [two, three, three]);
    }

    /// Without a thread to be had every item is done all the same, by the calling thread, and a stop ends them.
    #[test]
    fn items_are_done_when_no_thread_is_to_be_had() {
        NO_THREADS.set(true);
        for (items, one) in [(200, Duration::ZERO), (1_000, Duration::ZERO), (150, Duration::from_millis(1))] {
            let ticks = std::cell::Cell::new(0);
            let numbers: Vec<usize> = (0..items).collect();
            let own = std::thread::current().id();
            let work = |_: &mut (), number: &usize| {
                std::thread::sleep(one);
                (*number, std::thread::current().id())
            };
            let expected: Vec<_> = (0..items).map(|number| Some((number, own))).collect();
            let tick = || ticks.set(ticks.get() + 1);
            // (known to be large, and found to be slow)
            for bytes in [1 << 30, 0] {
                ticks.set(0);
                let answers = parallel_sized(bytes, &numbers, &AtomicBool::new(false), || (), work, &tick, 8);
                assert_eq!(answers, expected);
            }
            assert!(ticks.get() >= items, "the progress is told after each");
        }
        let stop = AtomicBool::new(false);
        let numbers: Vec<usize> = (0..1_000).collect();
        let work = |_: &mut (), number: &usize| stop.store(*number == 40, Ordering::Relaxed);
        let answers = parallel_sized(1 << 30, &numbers, &stop, || (), work, &|| {}, 8);
        assert_eq!(answers.iter().flatten().count(), 41);
        NO_THREADS.set(false);
    }

    /// What a worker's panic says is what the caller's says.
    #[test]
    fn a_panic_of_a_worker_keeps_its_words() {
        let numbers: Vec<usize> = (0..400).collect();
        for workers in [1, 4] {
            set_workers(Some(workers));
            let work = |_: &mut (), number: &usize| assert_ne!(*number, 300, "the words of the item");
            let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                parallel_chunked(&numbers, &AtomicBool::new(false), || (), work, &|| {}, 8)
            }));
            set_workers(None);
            let panic = panic.unwrap_err();
            assert!(
                panic.downcast_ref::<String>().is_some_and(|text| text.contains("the words of the item")),
                "{workers}"
            );
        }
    }

    /// A stop while the caller is alone and one while the workers are busy: no further item is begun.
    #[test]
    fn a_stop_ends_the_items() {
        for (bytes, stop_at) in [(0, 0), (0, 40), (1 << 30, 40)] {
            let stop = AtomicBool::new(false);
            let numbers: Vec<usize> = (0..2000).collect();
            let answers = parallel_sized(
                bytes,
                &numbers,
                &stop,
                || (),
                |(), number| {
                    std::thread::sleep(Duration::from_micros(500));
                    if *number == stop_at {
                        stop.store(true, Ordering::Relaxed);
                    }
                },
                &|| {},
                1,
            );
            let done = answers.iter().flatten().count();
            assert!(answers[stop_at].is_some() && done < 200, "{bytes} bytes, stop at {stop_at}: {done} items");
        }
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("simplegit-inplace-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn link_folder(link: &Path, target: &Path) -> bool {
        #[cfg(windows)]
        {
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .stdout(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
    }

    /// The cache of checked folders is bounded: a folder replaced by a link is noticed within `FOLDER_CACHE_FILES` files,
    /// and a worker that has cleared its cache refuses a path through the link at once.
    #[test]
    fn a_folder_replaced_by_a_link_is_noticed_within_the_flush_interval() {
        const { assert!(FOLDER_CACHE_FILES <= 16, "the approved interval") };
        let base = folder("junction");
        let (root, outside) = (base.join("root"), base.join("outside"));
        std::fs::create_dir_all(root.join("d")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let look = |p: &Path| std::fs::symlink_metadata(p);
        let make = |p: &Path| std::fs::create_dir(p);
        let mut cache: HashSet<PathBuf> = HashSet::new();
        // the first look finds a real folder and remembers it
        assert!(walk_folders_cached(&root, "d/f0.txt", true, &look, &make, Some(&mut cache)).is_ok());
        // swapped for a link
        std::fs::remove_dir(root.join("d")).unwrap();
        if !link_folder(&root.join("d"), &outside) {
            eprintln!("skipped: cannot make a folder link here");
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        // the cached folder is not looked at again (the stated trade-off) ...
        assert!(walk_folders_cached(&root, "d/f1.txt", true, &look, &make, Some(&mut cache)).is_ok());
        // ... until the worker's flush: then the link is refused and nothing is made outside the checkout
        cache.clear();
        let refused = walk_folders_cached(&root, "d/f2.txt", true, &look, &make, Some(&mut cache));
        assert!(refused.is_err_and(|text| text.contains("link")), "the link is refused");
        assert!(std::fs::read_dir(&outside).unwrap().next().is_none(), "nothing was made outside");
        #[cfg(windows)]
        let _ = std::fs::remove_dir(root.join("d"));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A file that appears between the delete and the create is somebody else's: the create refuses, it is not replaced.
    #[test]
    fn a_file_made_by_another_program_after_the_delete_is_never_replaced() {
        let dir = folder("exists");
        let path = dir.join("f.txt");
        std::fs::write(&path, "theirs").unwrap();
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        let error = create_after_delete(&path, &options, false).expect_err("the name is taken");
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "theirs");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Condition on the stat of the open handle: over 2,000 files it equals the stat of the path after the handle is
    /// closed (what the index entry records).
    #[test]
    fn the_stat_of_the_open_handle_is_the_stat_of_the_path_for_two_thousand_files() {
        let dir = folder("stat");
        let mut differ = 0;
        for i in 0..2000 {
            let path = dir.join(format!("f{i}.txt"));
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).unwrap();
            file.write_all(format!("content {i}\n").repeat(10).as_bytes()).unwrap();
            let held = stat_of(&file.metadata().unwrap());
            drop(file);
            let after = stat_of(&std::fs::symlink_metadata(&path).unwrap());
            if (held.ctime, held.mtime, held.size) != (after.ctime, after.mtime, after.size) {
                differ += 1;
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(differ, 0, "the handle's stat differs from the path's for {differ} of 2000 files");
    }

    // ------------------------------------------------------------------------------ one open (S7S3 F1 and F2)

    fn stat_fields(meta: &std::fs::Metadata) -> ((i32, u32), (i32, u32), u32) {
        let stat = stat_of(meta);
        (stat.ctime, stat.mtime, stat.size)
    }

    /// F1: the look's one open gives what `see` gives, the stat a path's look gives, and "can be replaced".
    #[test]
    fn one_open_looks_as_see_does_and_answers_the_replace_check() {
        let dir = folder("look-once");
        let path = dir.join("f.txt");
        std::fs::write(&path, "content\n").unwrap();
        let looked = look_once(&path, true);
        assert_eq!(looked.seen, see(&path));
        assert_eq!(looked.seen.kind, Kind::File);
        let by_path = std::fs::symlink_metadata(&path).unwrap();
        assert_eq!(stat_fields(looked.meta.as_ref().unwrap()), stat_fields(&by_path));
        assert_eq!(looked.replace, Replace::Can);
        let gone = look_once(&dir.join("missing.txt"), true);
        assert_eq!(gone.seen.kind, Kind::Missing);
        assert!(gone.meta.is_none());
        let folder_look = look_once(&dir, true);
        assert_eq!(folder_look.seen.kind, Kind::Dir);
        assert_ne!(folder_look.replace, Replace::Held);
        // a look where nothing is replaced asks nothing: see()'s look, and the replace check left to can_replace
        let plain = look_once(&path, false);
        assert_eq!(plain.seen, see(&path));
        assert_eq!(plain.replace, Replace::Ask);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// F1's fallbacks, each error injected into the look's open: 32 and 33 (sharing) say "held" with `see`'s look; 5
    /// (rights) and anything else leave the question to `can_replace`, with `see`'s look.
    #[cfg(windows)]
    #[test]
    fn the_looks_open_refused_falls_back_to_the_calls_of_before() {
        let dir = folder("look-fallback");
        let path = dir.join("f.txt");
        std::fs::write(&path, "content\n").unwrap();
        for (code, replace) in [(32, Replace::Held), (33, Replace::Held), (5, Replace::Ask), (1, Replace::Ask)] {
            fail_step(Some(("open", code)));
            let looked = look_once(&path, true);
            fail_step(None);
            assert_eq!(looked.replace, replace, "error {code}");
            assert_eq!(looked.seen, see(&path), "error {code}: the look is see()'s");
            // held: the look's metadata serves the stat check; otherwise the stat check looks again, as before
            assert_eq!(looked.meta.is_some(), replace == Replace::Held, "error {code}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// F1 without injection: a file another program holds open without delete sharing is "held", and still looked at.
    #[cfg(windows)]
    #[test]
    fn a_file_held_without_delete_sharing_is_held_and_still_looked_at() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = folder("look-held");
        let path = dir.join("f.txt");
        std::fs::write(&path, "content\n").unwrap();
        let holder = std::fs::OpenOptions::new().read(true).share_mode(3).open(&path).unwrap();
        let looked = look_once(&path, true);
        assert_eq!(looked.replace, Replace::Held);
        assert_eq!(looked.seen.kind, Kind::File);
        assert_eq!(can_replace(&path), Err(HELD_OPEN.to_string()), "the answer can_replace gives");
        drop(holder);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn read_only_file(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, "theirs\n").unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).unwrap();
        path
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn clear_after(path: &Path) {
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            let mut permissions = meta.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            let _ = std::fs::set_permissions(path, permissions);
        }
    }

    /// F2: the second look's handle deletes the file it looked at, a read-only one too, and the name is free at once.
    #[test]
    fn the_second_looks_handle_deletes_what_it_saw() {
        let dir = folder("held-delete");
        for (name, readonly) in [("plain.txt", false), ("readonly.txt", true)] {
            let path = if readonly { read_only_file(&dir, name) } else { dir.join(name) };
            if !readonly {
                std::fs::write(&path, "theirs\n").unwrap();
            }
            // another program reads it, sharing delete: a classic delete would leave the name "delete pending"
            let reader = std::fs::File::open(&path).unwrap();
            let (seen, meta, held) = second_look(&path);
            assert_eq!(seen, see(&path));
            assert_eq!(held.is_some(), cfg!(windows), "{name}");
            delete_seen(held, &path, meta.as_ref()).expect("deleted");
            assert!(std::fs::symlink_metadata(&path).is_err(), "{name} is gone");
            // the name is free at once, while the reader still has the file open
            let created = std::fs::OpenOptions::new().write(true).create_new(true).open(&path);
            assert!(created.is_ok(), "{name}: the name is free at once ({:?})", created.err());
            drop(created);
            drop(reader);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What one run of the handle delete did, with `failing` steps injected: the steps taken (from the first delete on
    /// the handle), whether the file was deleted, and whether the file left has its read-only bit.
    #[cfg(windows)]
    fn chain(dir: &Path, name: &str, readonly: bool, failing: &[(&'static str, i32)]) -> (Vec<String>, bool, bool) {
        let path = if readonly { read_only_file(dir, name) } else { dir.join(name) };
        if !readonly {
            std::fs::write(&path, "theirs\n").unwrap();
        }
        for step in failing {
            fail_step(Some(*step));
        }
        let (_, meta, held) = second_look(&path);
        assert!(held.is_some(), "{name}: the look has its handle");
        let _ = steps_taken();
        let deleted = delete_seen(held, &path, meta.as_ref());
        fail_step(None);
        let taken = steps_taken();
        let left = std::fs::symlink_metadata(&path);
        assert_eq!(deleted.is_ok(), left.is_err(), "{name}: {deleted:?}");
        let kept_bit = left.as_ref().is_ok_and(|meta| meta.permissions().readonly());
        if left.is_ok() {
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "theirs\n", "{name}: unchanged");
            clear_after(&path);
        }
        (taken, deleted.is_ok(), kept_bit)
    }

    #[cfg(windows)]
    fn names(steps: &[&str]) -> Vec<String> {
        steps.iter().map(|step| step.to_string()).collect()
    }

    /// F2, step 1: the POSIX delete that ignores the read-only bit, and nothing else; refused for rights or sharing, the
    /// refusal stands (no later step, nothing changed).
    #[cfg(windows)]
    #[test]
    fn the_handle_delete_step_1_ignores_the_read_only_bit() {
        let dir = folder("chain-1");
        assert_eq!(chain(&dir, "a.txt", true, &[]), (names(&["dispose-ex-readonly"]), true, false));
        for code in [5, 32] {
            let refused = chain(&dir, &format!("refused{code}.txt"), true, &[("dispose-ex-readonly", code)]);
            assert_eq!(refused, (names(&["dispose-ex-readonly"]), false, true), "error {code}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// F2, steps 2 and 3: only when step 1 is not offered (87, 50, 1) is the bit cleared on the handle and the plain
    /// POSIX delete made; a file without the bit skips the clearing; a refused clearing or POSIX delete changes nothing.
    #[cfg(windows)]
    #[test]
    fn the_handle_delete_steps_2_and_3_clear_the_bit_when_step_1_is_not_offered() {
        let dir = folder("chain-23");
        for code in [87, 50, 1] {
            let (taken, deleted, _) = chain(&dir, &format!("a{code}.txt"), true, &[("dispose-ex-readonly", code)]);
            assert_eq!((taken, deleted), (names(&["dispose-ex-readonly", "clear-readonly", "dispose-ex"]), true));
        }
        let plain = chain(&dir, "plain.txt", false, &[("dispose-ex-readonly", 87)]);
        assert_eq!(plain, (names(&["dispose-ex-readonly", "dispose-ex"]), true, false));
        let refused_clear = chain(&dir, "clear.txt", true, &[("dispose-ex-readonly", 87), ("clear-readonly", 5)]);
        assert_eq!(refused_clear, (names(&["dispose-ex-readonly", "clear-readonly"]), false, true));
        let refused = chain(&dir, "posix.txt", true, &[("dispose-ex-readonly", 87), ("dispose-ex", 5)]);
        let expected = names(&["dispose-ex-readonly", "clear-readonly", "dispose-ex", "restore-readonly"]);
        assert_eq!(refused, (expected, false, true), "refused: the bit is back");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// F2, step 4: the classic delete, only when the POSIX one is not offered; refused, the bit is back.
    #[cfg(windows)]
    #[test]
    fn the_handle_delete_step_4_is_the_classic_delete() {
        let dir = folder("chain-4");
        let not_offered = [("dispose-ex-readonly", 87), ("dispose-ex", 87)];
        let (taken, deleted, _) = chain(&dir, "a.txt", true, &not_offered);
        assert_eq!(
            (taken, deleted),
            (names(&["dispose-ex-readonly", "clear-readonly", "dispose-ex", "dispose"]), true)
        );
        let refused = chain(&dir, "b.txt", true, &[not_offered[0], not_offered[1], ("dispose", 5)]);
        let expected = names(&["dispose-ex-readonly", "clear-readonly", "dispose-ex", "dispose", "restore-readonly"]);
        assert_eq!(refused, (expected, false, true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// F2, step 5: the delete by name, only when no delete is offered on the handle, with the bit put back and the
    /// handle closed first. When that fails too, the file is as it was, read-only bit included.
    #[cfg(windows)]
    #[test]
    fn the_handle_delete_step_5_is_the_delete_by_name_and_a_failure_keeps_the_bit() {
        let dir = folder("chain-5");
        let none = [("dispose-ex-readonly", 87), ("dispose-ex", 50), ("dispose", 1)];
        let (taken, deleted, _) = chain(&dir, "a.txt", true, &none);
        let expected = names(&[
            "dispose-ex-readonly",
            "clear-readonly",
            "dispose-ex",
            "dispose",
            "restore-readonly",
            "remove-name",
        ]);
        assert_eq!((taken, deleted), (expected.clone(), true));
        let failed = chain(&dir, "b.txt", true, &[none[0], none[1], none[2], ("remove-name", 1)]);
        assert_eq!(failed, (expected, false, true), "every step failed: the file and its bit as they were");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// F2: a junction is deleted as the link it is; what it points to is not touched.
    #[test]
    fn the_second_looks_handle_deletes_a_link_not_its_target() {
        let dir = folder("held-link");
        let target = dir.join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("keep.txt"), "x").unwrap();
        let link = dir.join("link");
        if !link_folder(&link, &target) {
            eprintln!("skipped: cannot make a folder link here");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let (seen, meta, held) = second_look(&link);
        assert_eq!(seen.kind, Kind::Link);
        delete_seen(held, &link, meta.as_ref()).expect("deleted");
        assert!(std::fs::symlink_metadata(&link).is_err(), "the link is gone");
        assert!(target.join("keep.txt").exists(), "its target is untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
