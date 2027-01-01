//! A large file on its way from the server: `lfs/incomplete/sgd-<id>.part` in the store, held under a lock while a
//! process writes it. What a stop leaves is read again and continued. Only a part with the size and the digest of its
//! pointer gets the name of the object, flushed as [`super::store::Store::keep`] does it.

use super::digest::Hasher;
use super::pointer::Pointer;
use super::store::{Seen, Store, Written, seen};
use crate::native_write::flush::{self, Own};
use crate::native_write::{failpoint, sharing};
use std::fs::{File, TryLockError};
use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const FOLDER: &str = "incomplete";
const BUFFER: usize = 256 * 1024;
/// How long a part is asked for that is locked. A program which this process is just starting has a copy of every open file,
/// and the lock with it, until its own program begins: the part that was closed a moment ago looks as if somebody had it.
const STARTING: Duration = Duration::from_millis(200);
/// A part that nobody continued for so long goes.
const FORGOTTEN: Duration = Duration::from_secs(7 * 24 * 60 * 60);

pub(crate) struct Part {
    file: File,
    path: PathBuf,
    wanted: Pointer,
    hasher: Hasher,
    have: u64,
}

impl Part {
    /// The part of `wanted` with what an earlier try left, or an empty one when another process holds it.
    pub(crate) fn open(store: &Store, wanted: &Pointer, stop: &dyn Fn() -> bool) -> Result<Part> {
        let folder = store.root().join(FOLDER);
        sharing::create_lfs_folders(&folder)?;
        let shared = folder.join(format!("sgd-{}.part", wanted.oid));
        let (file, path) = match hold(&shared, STARTING, stop)? {
            Some(file) => (file, shared),
            None => {
                let own = folder.join(format!("sgd-{}-{}.part", wanted.oid, crate::revisions::unique_name()));
                let file = File::options().read(true).write(true).create_new(true).open(&own)?;
                sharing::lfs_file(&file, &own)?;
                let _ = file.try_lock();
                (file, own)
            }
        };
        let mut part = Part { file, path, wanted: wanted.clone(), hasher: Hasher::new(), have: 0 };
        part.take_up(stop)?;
        Ok(part)
    }

    /// Reads what is there. As much as the whole object or more can't be continued.
    fn take_up(&mut self, stop: &dyn Fn() -> bool) -> Result<()> {
        let there = self.file.metadata()?.len();
        if there == 0 {
            return Ok(());
        }
        if there > self.wanted.size {
            return self.start_again();
        }
        let mut buffer = vec![0u8; BUFFER];
        loop {
            if stop() {
                return Err(Error::other(crate::Cancelled));
            }
            match self.file.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    self.hasher.update(&buffer[..read]);
                    self.have += read as u64;
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        // (whole, but with another content: nothing to go on from)
        if self.have > self.wanted.size || self.is_whole() && !self.is_right() { self.start_again() } else { Ok(()) }
    }

    /// How many bytes are there: the server is asked for those after them.
    pub(crate) fn have(&self) -> u64 {
        self.have
    }

    pub(crate) fn is_whole(&self) -> bool {
        self.have == self.wanted.size
    }

    fn is_right(&mut self) -> bool {
        self.hasher.digest() == self.wanted.oid
    }

    /// The server gives it from the beginning.
    pub(crate) fn start_again(&mut self) -> Result<()> {
        self.file.set_len(0)?;
        self.file.seek(SeekFrom::Start(0))?;
        (self.hasher, self.have) = (Hasher::new(), 0);
        Ok(())
    }

    /// The next bytes. `InvalidData`: the server sends more than the pointer says; none of them is written.
    pub(crate) fn add(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.len() as u64 > self.wanted.size - self.have {
            return Err(Error::new(ErrorKind::InvalidData, "the server sent more than the file has"));
        }
        Written(&mut self.file).write_all(bytes)?;
        self.hasher.update(bytes);
        self.have += bytes.len() as u64;
        Ok(())
    }

    /// Gives it its place among the objects, and says what the file there is like. `InvalidData`: it is not the object, and
    /// the part is gone.
    pub(crate) fn finish(mut self, store: &Store) -> Result<Option<Seen>> {
        if !self.is_whole() || !self.is_right() {
            self.discard();
            return Err(Error::new(ErrorKind::InvalidData, "what the server sent is not the file"));
        }
        let target = store.path(&self.wanted.oid);
        let folder = target.parent().expect("a folder above");
        sharing::create_lfs_folders(folder)?;
        flush::file(&self.file, Own::LargeFile)?;
        let (whole, held) = (self.file.metadata()?, known(&self.file));
        failpoint("lfs:rename")?;
        // (the lock is held until the name has changed: see `hold`)
        std::fs::rename(&self.path, &target)?;
        crate::written::close(self.file, &target)?;
        super::store::flush_folders(folder, store.root())?;
        // (the new name changes one of the times; the rest must be that of the file which was written here)
        let is_it = |(identity, stamp): &Seen| {
            held.is_some_and(|(mine, _)| mine == *identity)
                && stamp.0 == whole.len()
                && whole.modified().is_ok_and(|modified| modified == stamp.1)
        };
        Ok(seen(&target).filter(is_it))
    }

    /// Takes it off the disk: it can't be continued, or the disk is full.
    pub(crate) fn discard(self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The part at `path`, under our lock. None: somebody else has it, or something that is no plain file has the name.
///
/// Whoever finishes a part renames it to the object. A process that opened it just before and gets the lock just after
/// holds the object, which must never be written to again. So the name has to be this file's still once it is locked.
fn hold(path: &Path, patience: Duration, stop: &dyn Fn() -> bool) -> Result<Option<File>> {
    let start = Instant::now();
    for _ in 0..3 {
        let mut options = File::options();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW | libc::O_NONBLOCK);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        let Ok(file) = options.open(path) else { return Ok(None) };
        if !file.metadata()?.is_file() {
            return Ok(None);
        }
        while let Err(refused) = file.try_lock() {
            if !matches!(refused, TryLockError::WouldBlock) || start.elapsed() >= patience {
                return Ok(None);
            }
            if stop() {
                return Err(Error::other(crate::Cancelled));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        failpoint("lfs:part-held")?;
        if is_named(&file, path) {
            // (one that another person began is that person's, and has its mode)
            if file.metadata()?.len() == 0 {
                let _ = sharing::lfs_file(&file, path);
            }
            return Ok(Some(file));
        }
    }
    Ok(None)
}

fn is_named(file: &File, path: &Path) -> bool {
    // (another name of the same file could be the object)
    matches!((known(file), there(path)), (Some(held), Some(there)) if held == there && held.1 == 1)
}

/// Which file it is on its disk.
#[cfg(unix)]
pub(super) type Identity = (u64, u64);
#[cfg(windows)]
pub(super) type Identity = (u32, u32, u32);

/// Which file is open, and how many names it has.
#[cfg(unix)]
fn known(file: &File) -> Option<(Identity, u64)> {
    file.metadata().ok().map(|meta| identity_of(&meta))
}

#[cfg(unix)]
fn identity_of(meta: &std::fs::Metadata) -> (Identity, u64) {
    use std::os::unix::fs::MetadataExt;
    ((meta.dev(), meta.ino()), meta.nlink())
}

/// The same for what has the name `path`. (A link is not followed.)
#[cfg(unix)]
pub(super) fn there(path: &Path) -> Option<(Identity, u64)> {
    std::fs::symlink_metadata(path).ok().map(|meta| identity_of(&meta))
}

#[cfg(windows)]
fn known(file: &File) -> Option<(Identity, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    // SAFETY: a structure of plain numbers, for which zero is a value.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open for the length of the call, and `info` is a structure of the kind it fills.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    let identity = (info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow);
    (ok != 0).then_some((identity, u64::from(info.nNumberOfLinks)))
}

#[cfg(windows)]
pub(super) fn there(path: &Path) -> Option<(Identity, u64)> {
    known(&open_attributes(path)?)
}

/// For its attributes only (FILE_READ_ATTRIBUTES). A link is not followed (FILE_FLAG_OPEN_REPARSE_POINT).
#[cfg(windows)]
fn open_attributes(path: &Path) -> Option<File> {
    use std::os::windows::fs::OpenOptionsExt;
    File::options().access_mode(0x80).custom_flags(0x0020_0000).open(path).ok()
}

/// What [`super::store::seen`] says of a plain file, which is opened once for it. None: no file, or a link or another reparse
/// point, for whose content the name has to be followed.
#[cfg(windows)]
pub(super) fn plain_file_there(path: &Path) -> Option<super::store::Seen> {
    use std::os::windows::fs::MetadataExt;
    let file = open_attributes(path)?;
    let meta = file.metadata().ok()?;
    // (FILE_ATTRIBUTE_REPARSE_POINT)
    if !meta.is_file() || meta.file_attributes() & 0x400 != 0 {
        return None;
    }
    let changed = crate::native_lfs::change_stamp_of(&file)?;
    Some((known(&file)?.0, (meta.len(), meta.modified().ok()?, changed)))
}

/// Removes the parts of ours that nobody continued for a week and nobody holds.
pub(crate) fn sweep(store: &Store, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(store.root().join(FOLDER)) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let is_ours = name.to_str().is_some_and(|name| name.starts_with("sgd-") && name.ends_with(".part"));
        let is_old = || {
            let modified = entry.metadata().ok().filter(|meta| meta.is_file()).and_then(|meta| meta.modified().ok());
            modified.and_then(|at| now.duration_since(at).ok()).is_some_and(|age| age > FORGOTTEN)
        };
        if is_ours && is_old() && matches!(hold(&entry.path(), Duration::ZERO, &|| false), Ok(Some(_))) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lfs::store::{Held, Reading};

    fn store(name: &str) -> (Store, PathBuf) {
        let folder = std::env::temp_dir().join(format!("sgd-lfs-part-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        (Store::of(&folder), folder)
    }

    fn of(content: &[u8]) -> Pointer {
        Pointer { oid: crate::lfs::digest::of(content), size: content.len() as u64, extended: false }
    }

    fn open(store: &Store, wanted: &Pointer) -> Part {
        Part::open(store, wanted, &|| false).unwrap()
    }

    fn is_stored(store: &Store, wanted: &Pointer) -> bool {
        matches!(store.look(wanted, &Reading::new(&crate::Cancel::new())), Ok(Held::Good(_)))
    }

    fn parts(folder: &Path) -> usize {
        std::fs::read_dir(folder.join("lfs/incomplete")).unwrap().count()
    }

    #[test]
    fn a_part_is_continued_and_only_the_whole_object_is_stored() {
        let (store, folder) = store("continued");
        let content = vec![7u8; 700_000];
        let wanted = of(&content);
        let mut part = open(&store, &wanted);
        part.add(&content[..300_000]).unwrap();
        drop(part);
        let mut part = open(&store, &wanted);
        assert_eq!(part.have(), 300_000);
        assert!(part.add(&content).is_err(), "more than the pointer says");
        assert_eq!(part.have(), 300_000);
        part.add(&content[300_000..]).unwrap();
        assert!(!is_stored(&store, &wanted));
        part.finish(&store).unwrap();
        assert!(is_stored(&store, &wanted) && parts(&folder) == 0);

        // another content of the same size, a part that is too short, and one that is longer than the object
        for (sent, left) in [(vec![8u8; 700_001], 0), (vec![7u8; 10], 0), (content.clone(), 900_000)] {
            let wanted = of(&vec![9u8; 700_001]);
            std::fs::write(folder.join(format!("lfs/incomplete/sgd-{}.part", wanted.oid)), vec![1u8; left]).unwrap();
            let mut part = open(&store, &wanted);
            assert_eq!(part.have(), 0);
            part.add(&sent).unwrap();
            assert_eq!(part.finish(&store).unwrap_err().kind(), ErrorKind::InvalidData);
            assert!(!is_stored(&store, &wanted) && parts(&folder) == 0);
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// A program that this process starts has a copy of every open file until its own program begins, and with the copy
    /// the lock. A download that is stopped and started again in that moment goes on with its part all the same.
    /// (On a busy computer the program can take longer to begin than the part is waited for. It is lost then, so that one try
    /// of five has to go on; without the wait none does.)
    #[cfg(unix)]
    #[test]
    fn a_program_that_is_just_starting_does_not_cost_the_part() {
        use std::io::Read;
        use std::os::unix::process::CommandExt;
        let (store, folder) = store("starting");
        let content = vec![7u8; 700_000];
        let wanted = of(&content);
        let mut had = Vec::new();
        while had.len() < 5 && !had.contains(&300_000) {
            let mut part = open(&store, &wanted);
            part.start_again().unwrap();
            part.add(&content[..300_000]).unwrap();
            let (mut begun, tell) = std::io::pipe().unwrap();
            let starting = std::thread::spawn(move || {
                let mut program = std::process::Command::new("true");
                // SAFETY: only write and usleep, which a child may call before its program begins.
                unsafe {
                    program.pre_exec(move || {
                        let fd = std::os::fd::AsRawFd::as_raw_fd(&tell);
                        libc::write(fd, b"x".as_ptr().cast(), 1);
                        libc::usleep(60_000);
                        Ok(())
                    });
                }
                program.status().unwrap()
            });
            begun.read_exact(&mut [0u8; 1]).unwrap();
            drop(part);
            let part = open(&store, &wanted);
            had.push(part.have());
            // (one that was not waited for has a name of its own)
            if part.have() == 0 {
                part.discard()
            } else {
                drop(part)
            }
            assert!(starting.join().unwrap().success());
        }
        assert_eq!(had.last(), Some(&300_000), "{had:?}");
        assert_eq!(parts(&folder), 1);
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// One that somebody really has is waited for a moment only, and a stop ends that wait.
    #[test]
    fn a_part_that_is_held_is_not_waited_for_for_long() {
        let (store, folder) = store("held");
        let wanted = of(&[7u8; 1_000]);
        let mut first = open(&store, &wanted);
        first.add(&[7u8; 300]).unwrap();
        let start = Instant::now();
        let second = open(&store, &wanted);
        assert!(start.elapsed() >= STARTING && second.have() == 0 && parts(&folder) == 2);
        second.discard();
        let asked = std::cell::Cell::new(0);
        let stops = || asked.replace(asked.get() + 1) == 2;
        let error = Part::open(&store, &wanted, &stops).err().expect("it was stopped");
        assert!(error.get_ref().is_some_and(|why| why.is::<crate::Cancelled>()), "{error}");
        assert!(asked.get() == 3 && parts(&folder) == 1);
        drop(first);
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// What arrived is not read again, until anything about the file is different: here its content, with the size and the
    /// time of the last write as they were.
    #[test]
    fn what_arrived_is_known_while_it_is_the_same_file() {
        use crate::lfs::store::Arrived;
        let (store, folder) = store("known");
        let content = vec![3u8; 1_000];
        let wanted = of(&content);
        let mut part = open(&store, &wanted);
        part.add(&content).unwrap();
        let seen = part.finish(&store).unwrap().expect("what the file is like");
        let path = store.path(&wanted.oid);
        let reads = |expected: usize| {
            let reading = Reading::new(&crate::Cancel::new());
            reading.knows(&Arrived { objects: [(path.clone(), seen)].into(), ..Arrived::default() });
            let count = std::rc::Rc::new(std::cell::Cell::new(0));
            let counted = count.clone();
            crate::native_write::set_failpoint(Some(Box::new(move |step| {
                counted.set(counted.get() + usize::from(step == "lfs:read"));
                None
            })));
            let held = store.look(&wanted, &reading).unwrap();
            crate::native_write::set_failpoint(None);
            assert_eq!(count.get(), expected);
            held
        };
        assert_eq!(reads(0), Held::Good(path.clone()));
        // (longer than a tick of the clock of any file system here)
        std::thread::sleep(Duration::from_millis(50));
        let set_back = |file: File| file.set_modified(seen.1.1).unwrap();
        std::fs::write(&path, vec![4u8; 1_000]).unwrap();
        set_back(File::options().write(true).open(&path).unwrap());
        assert_eq!(reads(1), Held::Damaged);
        // the right content again, in another file: read, and good
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, &content).unwrap();
        set_back(File::options().write(true).open(&path).unwrap());
        assert_eq!(reads(1), Held::Good(path.clone()));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn two_that_want_one_object_write_two_files() {
        let (store, folder) = store("two");
        let content = vec![5u8; 1_000];
        let wanted = of(&content);
        let (mut one, mut other) = (open(&store, &wanted), open(&store, &wanted));
        one.add(&content[..500]).unwrap();
        other.add(&content).unwrap();
        other.finish(&store).unwrap();
        one.add(&content[500..]).unwrap();
        one.finish(&store).unwrap();
        assert!(is_stored(&store, &wanted) && parts(&folder) == 0);
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// The part became the object between our open and our lock: the object is not touched.
    #[test]
    fn a_part_that_became_the_object_meanwhile_is_not_written_to() {
        let (store, folder) = store("became");
        let content = vec![6u8; 1_000];
        let wanted = of(&content);
        std::fs::create_dir_all(folder.join("lfs/incomplete")).unwrap();
        let name = folder.join(format!("lfs/incomplete/sgd-{}.part", wanted.oid));
        std::fs::write(&name, &content).unwrap();
        let (target, mut done) = (store.path(&wanted.oid), false);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        crate::native_write::set_failpoint(Some(Box::new(move |step| {
            if step == "lfs:part-held" && !std::mem::replace(&mut done, true) {
                std::fs::rename(&name, &target).unwrap();
            }
            None
        })));
        let mut part = open(&store, &wanted);
        crate::native_write::set_failpoint(None);
        assert_eq!(part.have(), 0, "a new part");
        part.start_again().unwrap();
        part.add(b"something").unwrap();
        assert!(is_stored(&store, &wanted));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_place_of_a_part_is_not_followed() {
        let (store, folder) = store("link");
        let wanted = of(b"content");
        std::fs::create_dir_all(folder.join("lfs/incomplete")).unwrap();
        std::fs::write(folder.join("mine"), "mine").unwrap();
        std::os::unix::fs::symlink(folder.join("mine"), folder.join(format!("lfs/incomplete/sgd-{}.part", wanted.oid)))
            .unwrap();
        let mut part = open(&store, &wanted);
        part.add(b"content").unwrap();
        part.finish(&store).unwrap();
        assert!(is_stored(&store, &wanted));
        assert_eq!(std::fs::read(folder.join("mine")).unwrap(), b"mine");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_part_of_ours_goes_after_a_week_unless_it_is_held() {
        let (store, folder) = store("sweep");
        let held = open(&store, &of(b"held"));
        drop(open(&store, &of(b"left")));
        std::fs::write(folder.join("lfs/incomplete/foreign.part"), "x").unwrap();
        sweep(&store, SystemTime::now() + FORGOTTEN - Duration::from_secs(60));
        assert_eq!(parts(&folder), 3);
        sweep(&store, SystemTime::now() + FORGOTTEN + Duration::from_secs(60));
        assert_eq!(parts(&folder), 2);
        drop(held);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
