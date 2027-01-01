//! The local store of Git LFS: `lfs/objects/<2>/<2>/<sha-256>` in the common Git folder, shared by all worktrees, as
//! git-lfs lays it out. It may hold the only copy of a file. So an object is copied to `lfs/tmp`, hashed on the way, flushed
//! and only then renamed into place; an object that is there counts only after its content was hashed; none is ever deleted.

use super::digest::Hasher;
use super::fetch::Missing;
use super::not_had::NotHad;
use super::part::{self, Identity};
use super::pointer::Pointer;
use crate::Cancel;
use crate::native_lfs::{Stamp, is_settled, stamp_of};
use crate::native_write::flush::{self, Own};
use crate::native_write::{failpoint, sharing};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::SystemTime;

const BUFFER: usize = 256 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct Store {
    root: PathBuf,
    common_directory: PathBuf,
}

/// Which file an object is and what its size and times are: it was read whole, or written here, when it was so.
pub(crate) type Seen = (Identity, Stamp);

/// What `path` is like now. None where one of these can't be told: such a file is read each time.
pub(super) fn seen(path: &Path) -> Option<Seen> {
    // (on Windows each of these questions opens the file, so a plain file answers them all at once)
    #[cfg(windows)]
    if let Some(seen) = part::plain_file_there(path) {
        return Some(seen);
    }
    let (identity, _) = part::there(path)?;
    Some((identity, stamp_of(path, &std::fs::metadata(path).ok()?)?))
}

/// The objects that an operation downloaded itself, by their paths. Their digests were right when they got their names.
#[derive(Default)]
pub(crate) struct Arrived {
    pub objects: HashMap<PathBuf, Seen>,
    /// What the person has to hear of the download when the operation is done.
    pub said: Vec<String>,
}

/// What one operation knows while it reads large files: the person's Cancel, and the objects that it has read whole. The
/// second proof of the same move only looks whether such an object is still the file that was read.
pub struct Reading {
    cancel: Cancel,
    whole: Mutex<HashMap<PathBuf, Seen>>,
    /// The operation ends a conflict: a file whose content is not in the store gets its pointer, as it had it before.
    ends_conflict: bool,
    conflict: Mutex<Conflict>,
    /// The person asked for the contents: a setting that leaves pointers is not followed.
    wants_contents: bool,
    /// Whether what is missing can still be downloaded, and what that is ([`super::bring`]).
    asks: AtomicBool,
    missing: Mutex<Vec<Missing>>,
    settled: Mutex<Settled>,
    pub(crate) copies: super::ahead::Copies,
}

/// What this operation has put on the disk of the store, and what it still has to.
#[derive(Default)]
struct Settled {
    objects: HashMap<PathBuf, Seen>,
    /// Folders with an object whose name is not flushed yet.
    folders: BTreeSet<PathBuf>,
}

/// What an operation that ends a conflict knows of the files, by their paths, and has to tell the person.
#[derive(Default)]
struct Conflict {
    /// Files that hold what the merge itself wrote there: nothing of the person's.
    of_the_merge: HashSet<String>,
    /// Files whose content no version of the conflict names.
    unnamed: HashSet<String>,
    pointers: BTreeSet<String>,
    /// Why their content could not be downloaded, if it was tried.
    why: NotHad,
    /// Where the store has the content of a file.
    kept: BTreeMap<String, String>,
    /// About the download itself.
    said: Vec<String>,
}

impl Reading {
    pub fn new(cancel: &Cancel) -> Reading {
        Reading {
            cancel: cancel.clone(),
            whole: Mutex::default(),
            ends_conflict: false,
            conflict: Mutex::default(),
            wants_contents: false,
            asks: AtomicBool::new(false),
            missing: Mutex::default(),
            settled: Mutex::default(),
            copies: Default::default(),
        }
    }

    /// For an operation that ends a conflict: it is not to fail because a content was never downloaded.
    pub(crate) fn that_ends_a_conflict(cancel: &Cancel) -> Reading {
        Reading { ends_conflict: true, ..Reading::new(cancel) }
    }

    /// For the download that the person asked for by itself.
    pub(crate) fn that_wants_contents(cancel: &Cancel) -> Reading {
        Reading { wants_contents: true, ..Reading::new(cancel) }
    }

    pub(crate) fn wants_contents(&self) -> bool {
        self.wants_contents
    }

    /// These need no second look at their content while they are the files that arrived, and no flush: they and their
    /// folders had it.
    pub(crate) fn knows(&self, arrived: &Arrived) {
        self.conflict().said.clone_from(&arrived.said);
        self.settled().objects.extend(arrived.objects.iter().map(|(path, seen)| (path.clone(), *seen)));
        self.whole().extend(arrived.objects.iter().map(|(path, seen)| (path.clone(), *seen)));
    }

    pub(crate) fn asks_for_missing(&self, asks: bool) {
        self.asks.store(asks, Ordering::Relaxed);
    }

    /// Whether a download can still bring what is missing; it is remembered then.
    pub(crate) fn can_ask(&self) -> bool {
        self.asks.load(Ordering::Relaxed)
    }

    pub(crate) fn is_missing(&self, files: Vec<Missing>) {
        *self.missing.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = files;
    }

    pub(crate) fn take_missing(&self) -> Vec<Missing> {
        std::mem::take(&mut *self.missing.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    pub(crate) fn could_not_have(&self, why: &NotHad) {
        self.conflict().why = why.clone();
    }

    /// `path` gets its pointer because its content could not be had, as the person's setting says.
    pub(crate) fn stays_a_pointer(&self, path: &str) {
        self.conflict().pointers.insert(path.to_string());
    }

    fn conflict(&self) -> std::sync::MutexGuard<'_, Conflict> {
        self.conflict.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn is_of_the_merge(&self, path: &str) {
        self.conflict().of_the_merge.insert(path.to_string());
    }

    pub(crate) fn is_unnamed(&self, path: &str) {
        self.conflict().unnamed.insert(path.to_string());
    }

    /// Whether the file at `path` may go without a copy in the store.
    pub(crate) fn may_go(&self, path: &str) -> bool {
        self.conflict().of_the_merge.contains(path)
    }

    /// Whether `path`, whose content is not in the store, gets its pointer. It is named in [`Reading::notices`] then.
    pub(crate) fn gets_a_pointer(&self, path: &str) -> bool {
        if self.ends_conflict {
            self.conflict().pointers.insert(path.to_string());
        }
        self.ends_conflict
    }

    /// The content of `path` is in the store as `object` ([`Store::shown`]).
    pub(crate) fn is_kept(&self, path: &str, object: String) {
        let mut conflict = self.conflict();
        if conflict.unnamed.contains(path) {
            conflict.kept.insert(path.to_string(), object);
        }
    }

    /// The sentences for the person, once the files are written.
    pub(crate) fn notices(&self) -> Vec<String> {
        let conflict = self.conflict();
        let mut notices = Vec::new();
        if !conflict.pointers.is_empty() {
            let files: Vec<String> = conflict.pointers.iter().cloned().collect();
            let said = match conflict.why == NotHad::default() {
                true => format!("The content of {} is not downloaded", named(&files)),
                false => conflict.why.said(&files),
            };
            notices.push(format!("{said}. Only the Git LFS pointer is there. To get it, use “Download LFS files”"));
        }
        drop(conflict);
        notices.extend(self.of_the_download());
        notices.extend(self.kept());
        notices
    }

    /// Those of them that are about the download itself.
    pub(crate) fn of_the_download(&self) -> Vec<String> {
        self.conflict().said.clone()
    }

    /// Those of them that are true as soon as the first file is written: where the content is that a file had.
    pub(crate) fn kept(&self) -> Vec<String> {
        // (it deletes at once what no commit and no stash names, and what one names later)
        let said = |(path, object): (&String, &String)| {
            format!("What {path} held is kept as {object} (“git lfs prune” may delete it there)")
        };
        self.conflict().kept.iter().map(said).collect()
    }

    /// For the writer, which hears the same Cancel.
    pub(crate) fn cancel(&self) -> &Cancel {
        &self.cancel
    }

    /// Asked for every part of a file that is read.
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// An answer that was given after a Cancel says nothing.
    pub(crate) fn check(&self) -> std::result::Result<(), crate::Cancelled> {
        self.cancel.check()
    }

    /// (Held for no flush: other threads settle objects meanwhile.)
    fn settled(&self) -> std::sync::MutexGuard<'_, Settled> {
        self.settled.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The object at `path` was flushed by this operation and has its name since then. The name is still to be flushed
    /// ([`Reading::settle_folders`]). The answer: what it is like now.
    pub(crate) fn is_placed(&self, path: &Path) -> Option<Seen> {
        let known = seen(path);
        let mut settled = self.settled();
        settled.objects.extend(known.map(|known| (path.to_path_buf(), known)));
        settled.folders.insert(path.parent().expect("a folder above").to_path_buf());
        known
    }

    /// Flushes the names of the objects that this operation goes by ([`Store::settle`], [`Reading::is_placed`]), each folder
    /// once. Before it returns, nothing may go that relies on them. After an error the folders are still to be flushed.
    pub(crate) fn settle_folders(&self, store: &Store) -> Result<()> {
        let owed = std::mem::take(&mut self.settled().folders);
        let top = store.root().parent();
        let mut folders: BTreeSet<&Path> = BTreeSet::new();
        for folder in &owed {
            for above in folder.ancestors() {
                // (up to the Git folder, which `lfs` itself may be new in)
                if !folders.insert(above) || Some(above) == top {
                    break;
                }
            }
        }
        let done = folders
            .into_iter()
            .rev()
            .try_for_each(|folder| failpoint("lfs:folder").and_then(|()| flush_folder(folder)));
        if done.is_err() {
            self.settled().folders.extend(owed);
        }
        done
    }

    fn whole(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, Seen>> {
        self.whole.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// What the store has for a pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Held {
    /// The content, its size and its digest compared by this operation; and where it is.
    Good(PathBuf),
    Missing,
    /// Something else has the name of the object.
    Damaged,
}

impl Store {
    pub(crate) fn of(common_directory: &Path) -> Store {
        Store { root: common_directory.join("lfs"), common_directory: common_directory.to_path_buf() }
    }

    /// The folder, for a look at the space that is free there. (It may not exist yet.)
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Where the object is. The name is made of the 64 hexadecimal digits only (`pointer::decode` lets no other through).
    pub(crate) fn path(&self, oid: &str) -> PathBuf {
        place(&self.root, oid)
    }

    /// Where the object is, for a person who works in `workdir`: the whole path when it is not below that folder (a linked
    /// worktree or a submodule).
    pub(crate) fn shown(&self, oid: &str, workdir: &Path) -> String {
        let path = self.path(oid);
        let shown = path.strip_prefix(workdir).unwrap_or(&path).display().to_string();
        if cfg!(windows) { shown.replace('\\', "/") } else { shown }
    }

    /// The object to write a file from: here, or in a repository that this one borrows its objects from (`git clone
    /// --shared`). Nothing is written there, and what it has does not count as stored here: its owner may clean it up.
    pub(crate) fn find(&self, pointer: &Pointer, reading: &Reading, may_copy: bool) -> Result<Held> {
        let copies_to = may_copy.then_some(self);
        let own = look_at(self.path(&pointer.oid), pointer, reading, copies_to);
        if matches!(own, Ok(Held::Good(_))) {
            return own;
        }
        let folders = crate::native::object_folders(&self.common_directory);
        let lent =
            folders.iter().skip(1).filter_map(|objects| Some(place(&objects.parent()?.join("lfs"), &pointer.oid)));
        for path in lent {
            if let Ok(found @ Held::Good(_)) = look_at(path, pointer, reading, copies_to) {
                return Ok(found);
            }
        }
        own
    }

    /// Whether something of the right size has the name of the object, here or where this repository borrows. It is not read:
    /// the operation that writes the file does that.
    pub(crate) fn seems_to_have(&self, pointer: &Pointer) -> bool {
        self.file_of(pointer).is_some()
    }

    /// Where that is.
    pub(crate) fn file_of(&self, pointer: &Pointer) -> Option<PathBuf> {
        let is_there =
            |path: &Path| std::fs::metadata(path).is_ok_and(|found| found.is_file() && found.len() == pointer.size);
        let own = self.path(&pointer.oid);
        if is_there(&own) {
            return Some(own);
        }
        let folders = crate::native::object_folders(&self.common_directory);
        let lenders = folders.iter().skip(1).filter_map(|objects| objects.parent());
        lenders.map(|lender| place(&lender.join("lfs"), &pointer.oid)).find(|path| is_there(path))
    }

    /// What this store has.
    pub(crate) fn look(&self, pointer: &Pointer, reading: &Reading) -> Result<Held> {
        look_at(self.path(&pointer.oid), pointer, reading, None)
    }

    /// For an object that was there already, whose content the caller has just compared: whoever wrote it may have flushed
    /// nothing (git-lfs does not), and what relies on it may be the end of the only other copy. So it is flushed, once in an
    /// operation while it is the same file; its folder follows with [`Reading::settle_folders`]. `open`: the object, open for
    /// a flush ([`open_to_flush`]). After an error the object counts as not there.
    pub(crate) fn settle(&self, oid: &str, open: Option<&File>, reading: &Reading) -> Result<()> {
        let path = self.path(oid);
        let before = seen(&path);
        if before.is_some() && reading.settled().objects.get(&path).copied() == before {
            return Ok(());
        }
        let opened = if open.is_none() { Some(open_to_flush(&path)?) } else { None };
        flush::file(open.or(opened.as_ref()).expect("one of them"), Own::LargeFile)?;
        if seen(&path) != before {
            return Err(Error::other("it was replaced meanwhile"));
        }
        let mut settled = reading.settled();
        settled.folders.insert(path.parent().expect("a folder above").to_path_buf());
        settled.objects.extend(before.map(|before| (path, before)));
        Ok(())
    }

    /// Puts the content of `file` into the store, which has to be what `expected` names. When this returns, the object is
    /// on the disk, and its name is after [`Reading::settle_folders`]; on an error only a temporary file was made, and it is
    /// removed again.
    pub(crate) fn keep(&self, file: &Path, expected: &Pointer, reading: &Reading) -> Result<()> {
        self.keep_telling(file, expected, reading, &|| reading.is_cancelled(), &|_| {})
    }

    /// The same until `stop` says yes, and `has` hears of each part how many bytes it had.
    pub(crate) fn keep_telling(
        &self,
        file: &Path,
        expected: &Pointer,
        reading: &Reading,
        stop: &dyn Fn() -> bool,
        has: &dyn Fn(u64),
    ) -> Result<()> {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let target = self.path(&expected.oid);
        let folder = target.parent().expect("a folder above");
        let waiting = self.root.join("tmp");
        sharing::create_lfs_folders(folder)?;
        sharing::create_lfs_folders(&waiting)?;
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let temporary = waiting.join(super::owner::name(&format!("{number}-{}", &expected.oid[..16])));
        let source = File::open(file)?;
        let mut object = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
        let shared = sharing::lfs_file(&object, &temporary);
        let written = shared
            .and_then(|()| failpoint("lfs:copy"))
            .and_then(|()| copy(one_more(source, expected.size), &mut Told(Written(&mut object), has), stop));
        let written = written.and_then(|found| failpoint("lfs:full").map(|()| found));
        let written = written.and_then(|found| flush::file(&object, Own::LargeFile).map(|()| found));
        // (a network disk tells a full quota here at the latest)
        let closed = crate::written::close(object, &temporary);
        let stored = written.and_then(|found| closed.map(|()| found)).and_then(|(oid, size)| {
            if oid != expected.oid || size != expected.size {
                return Err(Error::new(ErrorKind::InvalidData, "it changed while it was copied"));
            }
            failpoint("lfs:rename")?;
            std::fs::rename(&temporary, &target)?;
            reading.is_placed(&target);
            Ok(())
        });
        if stored.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        stored
    }
}

/// Three names and how many more there are.
pub(crate) fn named(files: &[String]) -> String {
    let more = files.len().saturating_sub(3);
    let shown = files.iter().take(3).map(String::as_str).collect::<Vec<_>>().join(", ");
    if more == 0 { shown } else { format!("{shown} and {more} more") }
}

fn place(root: &Path, oid: &str) -> PathBuf {
    root.join("objects").join(&oid[..2]).join(&oid[2..4]).join(oid)
}

/// Reads the whole object at `path`: a size that fits says nothing about the content. `copies_to`: a working file is to be
/// written from it, so the bytes may go into a copy there at once.
fn look_at(path: PathBuf, pointer: &Pointer, reading: &Reading, copies_to: Option<&Store>) -> Result<Held> {
    match std::fs::metadata(&path) {
        Ok(found) if found.is_file() && found.len() == pointer.size => {}
        Ok(_) => return Ok(Held::Damaged),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(Held::Missing);
        }
        Err(error) => return Err(error),
    }
    let before = seen(&path);
    if before.is_some_and(|before| before.1.0 == pointer.size) && reading.whole().get(&path).copied() == before {
        return Ok(Held::Good(path));
    }
    failpoint("lfs:read")?;
    let started = SystemTime::now();
    let copied = copies_to.and_then(|store| reading.copies.read(store, &path, pointer, reading));
    let (oid, size) = copied.unwrap_or_else(|| {
        copy(one_more(File::open(&path)?, pointer.size), &mut std::io::sink(), &|| reading.is_cancelled())
    })?;
    if oid != pointer.oid || size != pointer.size {
        return Ok(Held::Damaged);
    }
    if let Some(before) = before
        && is_settled(before.1, started)
        && seen(&path) == Some(before)
    {
        reading.whole().insert(path.clone(), before);
    }
    Ok(Held::Good(path))
}

/// A file that a content is written to, part by part (a disk may become full at any of them).
pub(super) struct Written<'a>(pub &'a mut File);

impl Write for Written<'_> {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        failpoint("lfs:part")?;
        self.0.write(bytes)
    }

    fn flush(&mut self) -> Result<()> {
        self.0.flush()
    }
}

struct Told<'a>(Written<'a>, &'a dyn Fn(u64));

impl Write for Told<'_> {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        let count = self.0.write(bytes)?;
        (self.1)(count as u64);
        Ok(count)
    }

    fn flush(&mut self) -> Result<()> {
        self.0.flush()
    }
}

/// Whether [`copy`] ended because its `stop` turned true.
pub(crate) fn was_cancelled(error: &Error) -> bool {
    error.get_ref().is_some_and(|cause| cause.is::<crate::Cancelled>())
}

/// The object is not any more what the proof found it to be, and files may have been written since.
#[derive(Debug)]
pub(super) struct ChangedMeanwhile;

impl std::fmt::Display for ChangedMeanwhile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("its content in .git/lfs changed meanwhile")
    }
}

impl std::error::Error for ChangedMeanwhile {}

/// Whether [`super::smudge::Source::write_to`] ended because the object changed after the proof.
pub(crate) fn has_changed(error: &Error) -> bool {
    error.get_ref().is_some_and(|cause| cause.is::<ChangedMeanwhile>())
}

/// `from`, which is to have `size` bytes, up to one byte more: that one shows that it grew. A file that somebody goes on
/// writing to has no end.
pub(super) fn one_more<R: Read>(from: R, size: u64) -> std::io::Take<R> {
    from.take(size.saturating_add(1))
}

/// Copies `from` to `to` and gives the digest and the size of what went through. An error when `stop` turned true.
pub(crate) fn copy(mut from: impl Read, to: &mut dyn Write, stop: &dyn Fn() -> bool) -> Result<(String, u64)> {
    let mut hasher = Hasher::new();
    let mut buffer = vec![0u8; BUFFER];
    let mut size = 0u64;
    loop {
        if stop() {
            return Err(Error::other(crate::Cancelled));
        }
        let read = match from.read(&mut buffer) {
            Ok(0) => return Ok((hasher.digest(), size)),
            Ok(read) => read,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        hasher.update(&buffer[..read]);
        to.write_all(&buffer[..read])?;
        size += read as u64;
    }
}

/// (Windows flushes only what is open for writing.)
pub(crate) fn open_to_flush(path: &Path) -> Result<File> {
    if cfg!(windows) { File::options().read(true).write(true).open(path) } else { crate::plain_file::open(path) }
}

/// The disk (some network and FUSE disks) has no flush for a folder. That is no write that failed: the object itself is
/// flushed, and nobody can do more there.
#[cfg(unix)]
fn has_no_folder_flush(error: &Error) -> bool {
    [libc::EINVAL, libc::ENOTSUP, libc::EOPNOTSUPP, libc::ENOSYS, libc::ENOTTY]
        .iter()
        .any(|code| error.raw_os_error() == Some(*code))
}

/// A name is on the disk only when its folder is flushed, and a new folder when the one above it is.
#[cfg(unix)]
pub(super) fn flush_folders(from: &Path, root: &Path) -> Result<()> {
    for folder in from.ancestors() {
        flush_folder(folder)?;
        // (up to the Git folder, which `lfs` itself may be new in)
        if Some(folder) == root.parent() {
            break;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn flush_folder(folder: &Path) -> Result<()> {
    File::open(folder)?.sync_all().or_else(|error| if has_no_folder_flush(&error) { Ok(()) } else { Err(error) })
}

#[cfg(not(unix))]
fn flush_folder(_: &Path) -> Result<()> {
    Ok(())
}

#[cfg(not(unix))]
pub(super) fn flush_folders(_: &Path, _: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_grows_without_an_end_is_read_to_one_byte_more() {
        let longest = BUFFER as u64 * 3;
        for size in [0, 5, BUFFER as u64, longest] {
            let parts = std::cell::Cell::new(0);
            // (it would stop here, with an error, long after the size)
            let stop = || parts.replace(parts.get() + 1) > 100;
            let (_, read) = copy(one_more(std::io::repeat(7), size), &mut std::io::sink(), &stop).unwrap();
            assert_eq!(read, size + 1);
        }
        let exact = copy(one_more(&[7u8; 5][..], 5), &mut std::io::sink(), &|| false).unwrap();
        assert_eq!(exact, copy(&[7u8; 5][..], &mut std::io::sink(), &|| false).unwrap());
    }

    /// A look says what the questions one by one say, and every change of a file is seen: another content of the same length with
    /// the old time, another file in its place, and what a link leads to.
    #[test]
    fn a_look_sees_every_change() {
        let folder = std::env::temp_dir().join(format!("sgd-lfs-look-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let [file, other, link] = ["file", "other", "link"].map(|name| folder.join(name));
        assert_eq!(seen(&file), None);
        std::fs::write(&file, "one").unwrap();
        let time = std::fs::metadata(&file).unwrap().modified().unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&file, &link).unwrap();
        // (a system where a person may make no links has none here)
        #[cfg(windows)]
        let _ = std::os::windows::fs::symlink_file(&file, &link);
        let one_by_one = |path: &Path| {
            let meta = std::fs::metadata(path).ok()?;
            Some((part::there(path)?.0, stamp_of(path, &meta)?))
        };
        let looks = || {
            let looks = [&file, &link].map(|path| seen(path));
            assert_eq!(looks, [&file, &link].map(|path| one_by_one(path)));
            looks
        };
        let first = looks();
        assert!(first[0].is_some() && first == looks(), "nobody has written");
        let step = || std::thread::sleep(std::time::Duration::from_millis(40));
        let differs = |known: &[Option<Seen>; 2]| {
            let now = looks();
            assert!(now[0] != known[0] && (known[1].is_none() || now[1] != known[1]), "{known:?} {now:?}");
            now
        };
        step();
        std::fs::write(&file, "two").unwrap();
        File::options().write(true).open(&file).unwrap().set_modified(time).unwrap();
        let second = differs(&first);
        step();
        std::fs::write(&other, "two").unwrap();
        File::options().write(true).open(&other).unwrap().set_modified(time).unwrap();
        std::fs::rename(&other, &file).unwrap();
        differs(&second);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_disk_without_a_flush_for_folders_is_told_from_a_write_that_failed() {
        let of = |code: i32| has_no_folder_flush(&Error::from_raw_os_error(code));
        assert!([libc::EINVAL, libc::ENOTSUP, libc::ENOSYS].into_iter().all(of));
        assert!(![libc::EIO, libc::ENOSPC, libc::EDQUOT, libc::EACCES, libc::EROFS].into_iter().any(of));
        assert!(!has_no_folder_flush(&Error::other("no system error")));
    }
}
