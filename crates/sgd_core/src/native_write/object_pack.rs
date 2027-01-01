//! Many new contents in one pack, in place of a file for each.
//!
//! For each new file in the object folder the system makes a name, writes, flushes and closes. On Windows that is dear, with and
//! without a virus scanner. A pack is one file with its index, and every Git reads it.
//!
//! **Nothing is on the disk until all contents are there.** [`ObjectPack::add`] keeps what is new in memory. At the end
//! [`ObjectPack::finish`] writes one pack, or single files when they are fewer than [`AT_LEAST`]. Until so many are there they are
//! held as they are, because a single file is compressed when it is written; then they are compressed when they come.
//!
//! **At most [`HELD`] bytes are held, and a pack begins only where [`AT_LEAST`] contents are held at the same time:** when the next one
//! doesn't fit, what is held becomes a pack if they are so many, and single files if not; then the count begins anew. A content
//! above [`LARGEST`] is never held and becomes a single file at once.
//!
//! **The order:** the pack and its index under names of their own, flushed and closed; then the `.keep` file
//! ([`KeptPacks`]), the pack's name, and the index's name last, because others see a pack by its index. Until something names the
//! contents, a repack or a clean-up by another program would delete them, so the `.keep` file stays as long as the caller
//! holds what [`ObjectPack::finish`] returns.
//!
//! **Stopped on the way:** an error or a cancel removes the temporary files. A kill leaves them, and `git gc` takes them when they
//! are old, by their names `tmp_pack_*` and `tmp_idx_*`. What it leaves between the three names is the matter of [`KeptPacks`].
//!
//! The form is that of Git's documentation (gitformat-pack): version 2, whole objects only, and an index of version 2.

use super::kept_packs::KeptPacks;
use super::staging::{STORING_AT_ONCE, threads_for, with_stores};
use super::stored::Stored;
use super::{Objects, failpoint, flush, lock_file};
use crate::Cancel;
use crate::errors::git_error;
use crate::object_id::{Format, IdSet};
use anyhow::Result;
use flate2::{Compression, Crc, write::ZlibEncoder};
use git2::{ObjectType, Odb, OdbLookupFlags, Oid};
use sha1::Digest;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

/// From so many new contents on a pack is made. A fetch of Git draws the line there, too (`transfer.unpackLimit`), and on
/// Windows, with and without a virus scanner, a pack of 100 contents was written sooner than 100 files.
pub(crate) const AT_LEAST: usize = 100;
/// So many threads add contents or compress them, at most. Nobody makes a file in the object folder meanwhile, so that they don't wait for each
/// other there on Windows, as threads do that store files.
pub(crate) const AT_ONCE: usize = 4;
/// A larger content is a single file: there is one to wait for, as with a pack.
const LARGEST: usize = 1024 * 1024;
/// So many bytes of contents are held.
const HELD: usize = 64 * 1024 * 1024;

/// A content that waits.
struct Held {
    id: Oid,
    /// The content as it is, or its bytes in a pack: kind and size, and the compressed content.
    bytes: Vec<u8>,
    is_plain: bool,
}

#[derive(Default)]
struct Waiting {
    contents: Vec<Held>,
    bytes: usize,
    /// All that came, also what is not held any more.
    ids: IdSet,
    has_packs: bool,
    #[cfg(test)]
    most: usize,
}

/// Where the packs go.
struct Place<'a> {
    objects: Objects,
    format: Format,
    cancel: &'a Cancel,
}

/// Collects new blobs for the object folder of one repository. Several threads can add to it.
pub(crate) struct ObjectPack<'a> {
    place: Place<'a>,
    /// So many bytes at most ([`HELD`]).
    held: usize,
    waiting: Mutex<(Waiting, KeptPacks)>,
    /// When all were there ([`ObjectPack::settle`]): what was held, whether it goes into a pack, and how many threads came for it.
    left: OnceLock<(Left, bool)>,
    helpers: AtomicUsize,
}

impl<'a> ObjectPack<'a> {
    pub(crate) fn new(repo: &git2::Repository, cancel: &'a Cancel) -> Result<ObjectPack<'a>> {
        let objects = Objects::of(repo);
        let kept = KeptPacks::of(&objects.folder);
        let format = Format::of(repo).map_err(|error| super::fatal(&error))?;
        let waiting = Mutex::new((Waiting::default(), kept));
        Ok(ObjectPack {
            place: Place { objects, format, cancel },
            held: HELD,
            waiting,
            left: OnceLock::new(),
            helpers: AtomicUsize::new(0),
        })
    }

    /// Takes the blob `content` in, unless the repository has it: then it is made young, as by [`Stored::write`]. (No look for packs
    /// that came meanwhile: to have a content twice does no harm.)
    pub(crate) fn add(&self, odb: &Odb<'_>, content: &[u8]) -> Result<Stored> {
        let fatal = |error: git2::Error| super::fatal(&error);
        if content.len() > LARGEST {
            return Stored::write(odb, content).map_err(fatal);
        }
        let id = self.place.format.hash(ObjectType::Blob, content).map_err(fatal)?;
        if lock(&self.waiting).0.ids.contains(&id) {
            return Ok(Stored::in_a_pack(id));
        }
        if self.place.objects.make_young(id) {
            return Ok(Stored::from(id));
        }
        if odb.exists_ext(id, OdbLookupFlags::NO_REFRESH) {
            return Stored::write(odb, content).map_err(fatal);
        }
        let is_plain = {
            let waiting = &mut lock(&self.waiting).0;
            // (another thread can have read the same content)
            if !waiting.ids.insert(id) {
                return Ok(Stored::in_a_pack(id));
            }
            waiting.contents.len() + 1 < AT_LEAST
        };
        let plain = || Held { id, bytes: content.to_vec(), is_plain: true };
        let mut held = if is_plain { plain() } else { Held::compressed(id, content)? };
        let mut waiting = lock(&self.waiting);
        let (waiting, kept) = &mut *waiting;
        if waiting.bytes + held.bytes.len() > self.held {
            self.place.make_room(odb, waiting, kept)?;
        }
        if !held.is_plain && waiting.contents.len() + 1 < AT_LEAST {
            held = plain(); // (room was made meanwhile: so few are always held as they are)
        }
        waiting.bytes += held.bytes.len();
        waiting.contents.push(held);
        #[cfg(test)]
        {
            waiting.most = waiting.most.max(waiting.bytes);
        }
        // (or in a file, by `make_room`: the index looks for its name in both cases)
        Ok(Stored::in_a_pack(id))
    }

    /// For each thread that added, when nothing more comes: together they compress what is held for the pack, or write it into files
    /// (as many threads as in a staging without a pack). `order` is that of the paths: when several files can't be written, the
    /// error is that of the first one.
    pub(crate) fn settle(&self, odb: &Odb<'_>, order: impl FnOnce() -> Vec<Oid>) {
        let (left, is_pack) = self.left.get_or_init(|| {
            let contents = std::mem::take(&mut lock(&self.waiting).0.contents);
            if contents.len() >= AT_LEAST {
                let (plain, compressed) = contents.into_iter().partition(|held| held.is_plain);
                lock(&self.waiting).0.contents = compressed;
                return (Left::new(plain), true);
            }
            let mut held: HashMap<Oid, Held> = contents.into_iter().map(|held| (held.id, held)).collect();
            let mut contents: Vec<Held> = order().iter().filter_map(|id| held.remove(id)).collect();
            contents.extend(held.into_values());
            (Left::new(contents), false)
        });
        if self.helpers.fetch_add(1, Ordering::Relaxed) >= if *is_pack { AT_ONCE } else { STORING_AT_ONCE } {
            return;
        }
        left.each(self.place.cancel, |held| match is_pack {
            false => held.write(odb),
            true => {
                let held = Held::compressed(held.id, &held.bytes)?;
                lock(&self.waiting).0.contents.push(held);
                Ok(())
            }
        });
    }

    /// After [`ObjectPack::settle`]: writes the pack. The caller holds what it gets until something names the contents. `None`: no
    /// pack was made, and everything is in files of its own ([`Stored::in_a_file`]).
    pub(crate) fn finish(self, odb: &Odb<'_>) -> Result<Option<KeptPacks>> {
        self.settle(odb, Vec::new); // (what nobody has settled)
        let (mut waiting, kept) = self.waiting.into_inner().unwrap_or_else(PoisonError::into_inner);
        self.left.into_inner().map_or(Ok(()), |(left, _)| left.end())?;
        self.place.write(&mut waiting, &kept)?;
        Ok(waiting.has_packs.then_some(kept))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Contents that several threads work on, one after the other, and the first of them that failed.
struct Left {
    contents: Mutex<std::iter::Enumerate<std::vec::IntoIter<Held>>>,
    failed: Mutex<Option<(usize, anyhow::Error)>>,
}

impl Left {
    fn new(contents: Vec<Held>) -> Left {
        Left { contents: Mutex::new(contents.into_iter().enumerate()), failed: Mutex::new(None) }
    }

    /// One thread's part: does `work` until nothing is left. After a failure nobody begins with another one.
    fn each(&self, cancel: &Cancel, work: impl Fn(&Held) -> Result<()>) {
        let next = || lock(&self.contents).next();
        while let Some((at, held)) = next() {
            if let Err(error) = cancel.check().map_err(anyhow::Error::from).and_then(|()| work(&held)) {
                *lock(&self.contents) = Vec::new().into_iter().enumerate();
                let mut failed = lock(&self.failed);
                if failed.as_ref().is_none_or(|(first, _)| at < *first) {
                    *failed = Some((at, error));
                }
            }
        }
    }

    fn end(self) -> Result<()> {
        self.failed.into_inner().unwrap_or_else(PoisonError::into_inner).map_or(Ok(()), |(_, error)| Err(error))
    }
}

impl Held {
    fn compressed(id: Oid, content: &[u8]) -> Result<Held> {
        // three bits for the kind (3 is a blob) and four for the size, then seven for each byte; the high bit says that one follows
        let mut size = content.len();
        let mut bytes = vec![(3 << 4) | (size & 15) as u8];
        size >>= 4;
        while size > 0 {
            *bytes.last_mut().expect("one byte at least") |= 0x80;
            bytes.push((size & 0x7f) as u8);
            size >>= 7;
        }
        let mut encoder = ZlibEncoder::new(bytes, Compression::fast());
        let done = encoder.write_all(content).and_then(|()| encoder.finish());
        let mut bytes = done.map_err(|error| cannot("compress a content", &error))?;
        bytes.shrink_to_fit();
        Ok(Held { id, bytes, is_plain: false })
    }

    /// As a file of its own. (Compressed is only what goes into a pack.)
    fn write(&self, odb: &Odb<'_>) -> Result<()> {
        debug_assert!(self.is_plain);
        Stored::write(odb, &self.bytes).map(drop).map_err(|error| super::fatal(&error))
    }
}

fn cannot(what: &str, error: &std::io::Error) -> anyhow::Error {
    git_error(format!("fatal: cannot {what}: {error}"), 128)
}

impl Place<'_> {
    /// Compresses what is held as it is, on several threads.
    fn compress(&self, waiting: &mut Waiting) -> Result<()> {
        let (plain, compressed): (Vec<Held>, Vec<Held>) =
            std::mem::take(&mut waiting.contents).into_iter().partition(|held| held.is_plain);
        let threads = threads_for(plain.len(), AT_ONCE);
        let (left, all) = (Left::new(plain), Mutex::new(compressed));
        let part = || {
            left.each(self.cancel, |held| {
                let held = Held::compressed(held.id, &held.bytes)?;
                lock(&all).push(held);
                Ok(())
            });
        };
        std::thread::scope(|scope| {
            for _ in 1..threads {
                scope.spawn(part);
            }
            part();
        });
        left.end()?;
        waiting.contents = all.into_inner().unwrap_or_else(PoisonError::into_inner);
        waiting.bytes = waiting.contents.iter().map(|held| held.bytes.len()).sum();
        Ok(())
    }

    fn make_room(&self, odb: &Odb<'_>, waiting: &mut Waiting, kept: &KeptPacks) -> Result<()> {
        if waiting.contents.len() >= AT_LEAST {
            return self.write(waiting, kept);
        }
        waiting.bytes = 0;
        self.write_files(odb, std::mem::take(&mut waiting.contents))
    }

    /// Writes each content into a file of its own, on as many threads as a staging without a pack.
    fn write_files(&self, odb: &Odb<'_>, contents: Vec<Held>) -> Result<()> {
        let threads = threads_for(contents.len(), STORING_AT_ONCE);
        let left = Left::new(contents);
        with_stores(&self.objects, odb, threads, |odb| {
            left.each(self.cancel, |held| held.write(odb));
        })?;
        left.end()
    }

    /// Writes one pack with all that waits.
    fn write(&self, waiting: &mut Waiting, kept: &KeptPacks) -> Result<()> {
        if waiting.contents.is_empty() {
            return Ok(());
        }
        self.cancel.check()?;
        self.compress(waiting)?;
        let mut contents = std::mem::take(&mut waiting.contents);
        // (as the index wants them; and the same contents make the same pack, whichever thread was first)
        contents.sort_unstable_by(|a, b| a.id.as_bytes().cmp(b.id.as_bytes()));
        waiting.bytes = 0;
        waiting.has_packs = true;
        match self.format {
            Format::Sha1 => self.write_with::<sha1::Sha1>(contents, kept),
            Format::Sha256 => self.write_with::<sha2::Sha256>(contents, kept),
        }
    }

    fn write_with<D: Digest>(&self, contents: Vec<Held>, kept: &KeptPacks) -> Result<()> {
        let folder = self.objects.folder.join("pack");
        let failed = |error: std::io::Error| cannot(&format!("write a pack into {}", folder.display()), &error);
        super::sharing::create_folders(&folder).map_err(failed)?;
        let mut pack = Temporary::<D>::new(&folder, "tmp_pack_").map_err(failed)?;
        let mut entries: Vec<(Oid, u32, u32)> = Vec::with_capacity(contents.len());
        let mut write = || -> std::io::Result<()> {
            pack.put(b"PACK")?;
            pack.put(&2u32.to_be_bytes())?;
            pack.put(&number(contents.len())?.to_be_bytes())?;
            for held in &contents {
                let mut sum = Crc::new();
                sum.update(&held.bytes);
                entries.push((held.id, sum.sum(), number(pack.length)?));
                pack.put(&held.bytes)?;
            }
            Ok(())
        };
        write().map_err(failed)?;
        drop(contents);
        let (pack, sum) = pack.end().map_err(failed)?;
        failpoint("pack:written").map_err(failed)?;
        self.cancel.check()?;
        let index = index::<D>(&folder, &entries, &sum).map_err(failed)?;
        self.cancel.check()?;
        let name = folder.join(format!("pack-{}", hex(&sum)));
        kept.keep(&name).map_err(failed)?;
        let path = name.with_extension("pack");
        let is_new = pack.name(&path).map_err(failed)?;
        let index_path = name.with_extension("idx");
        if let Err(error) = failpoint("pack:named").and_then(|()| index.name(&index_path)) {
            // (Git never removes a pack without an index. With any index somebody else can be using it)
            let has_one = std::fs::symlink_metadata(index_path).is_ok_and(|there| there.is_file() && there.len() > 0);
            if is_new && !has_one {
                let _ = std::fs::remove_file(&path);
            }
            return Err(failed(error));
        }
        flush::pack_folder(&folder).map_err(failed)?;
        failpoint("pack:seen").map_err(failed)
    }
}

/// (A pack here is never longer than [`HELD`] and one content more.)
fn number(length: usize) -> std::io::Result<u32> {
    let fits = u32::try_from(length).ok().filter(|length| *length < 1 << 31);
    fits.ok_or_else(|| std::io::Error::other("a pack with too much in it"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The index of a pack: how many ids begin with each byte or a smaller one, the ids in their order, and for each the check sum of its
/// bytes in the pack and where they are.
fn index<D: Digest>(folder: &Path, entries: &[(Oid, u32, u32)], pack: &[u8]) -> std::io::Result<Written> {
    let mut index = Temporary::<D>::new(folder, "tmp_idx_")?;
    index.put(b"\xfftOc")?;
    index.put(&2u32.to_be_bytes())?;
    let mut counts = [0u32; 256];
    for (id, _, _) in entries {
        counts[usize::from(id.as_bytes()[0])] += 1;
    }
    let mut so_far = 0;
    for count in counts {
        so_far += count;
        index.put(&so_far.to_be_bytes())?;
    }
    for (id, _, _) in entries {
        index.put(id.as_bytes())?;
    }
    for (_, sum, _) in entries {
        index.put(&sum.to_be_bytes())?;
    }
    for (_, _, at) in entries {
        index.put(&at.to_be_bytes())?;
    }
    index.put(pack)?;
    index.end().map(|(index, _)| index)
}

/// A file that is being written, with the check sum of what is in it. It is removed unless it gets its name.
struct Temporary<D> {
    file: BufWriter<File>,
    path: Written,
    sum: D,
    length: usize,
}

/// A whole file, flushed and closed, under a name of its own.
struct Written(PathBuf);

impl Drop for Written {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl<D: Digest> Temporary<D> {
    fn new(folder: &Path, begin: &str) -> std::io::Result<Temporary<D>> {
        let path = folder.join(format!("{begin}{}", crate::revisions::unique_name()));
        let file = lock_file::create_exclusive_with(&path, |path| {
            let mut options = File::options();
            options.write(true).create_new(true);
            // (nobody writes into a pack again, and Git makes both files so)
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o444);
            #[cfg(windows)]
            std::os::windows::fs::OpenOptionsExt::attributes(&mut options, 0x1); // FILE_ATTRIBUTE_READONLY
            options.open(path)
        })?;
        Ok(Temporary { file: BufWriter::with_capacity(1 << 16, file), path: Written(path), sum: D::new(), length: 0 })
    }

    fn put(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.sum.update(bytes);
        self.length += bytes.len();
        self.file.write_all(bytes)
    }

    /// The check sum at the end, the flush, and the file is closed.
    fn end(mut self) -> std::io::Result<(Written, Vec<u8>)> {
        let sum = self.sum.finalize().to_vec();
        self.file.write_all(&sum)?;
        let file = self.file.into_inner().map_err(|error| error.into_error())?;
        flush::pack(&file)?;
        crate::written::close(file, &self.path.0)?;
        Ok((self.path, sum))
    }
}

impl Written {
    /// False when a file had the name already. The same one stays, and one with something else in it is replaced: it is damaged,
    /// or else nobody would have missed the contents.
    fn name(self, name: &Path) -> std::io::Result<bool> {
        let there = std::fs::symlink_metadata(name).ok();
        let is_same = |there: &std::fs::Metadata| -> std::io::Result<bool> {
            Ok(there.is_file()
                && there.len() == std::fs::symlink_metadata(&self.0)?.len()
                && std::fs::read(name)? == std::fs::read(&self.0)?)
        };
        if there.as_ref().is_some_and(|there| is_same(there).unwrap_or(false)) {
            return Ok(false);
        }
        let rename = || {
            super::index_txn::rename_with_retry(&self.0, name, std::time::Duration::from_millis(300))
                .map_err(|error| std::io::Error::other(error.message().to_string()))
        };
        // (Windows replaces no file that is read-only)
        rename().or_else(|error| match &there {
            Some(_) => std::fs::remove_file(name).and_then(|()| rename()),
            None => Err(error),
        })?;
        std::mem::forget(self);
        Ok(there.is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_tests::common::{Sandbox, run};

    fn repository(name: &str) -> (Sandbox, PathBuf, git2::Repository) {
        let sandbox = Sandbox::new(name);
        let folder = sandbox.init("repo");
        let repo = git2::Repository::open(&folder).unwrap();
        (sandbox, folder, repo)
    }

    /// The names with this ending in the pack folder.
    fn packs(folder: &Path, ending: &str) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(folder.join(".git/objects/pack")) else { return Vec::new() };
        let paths = entries.map(|entry| entry.unwrap().path());
        paths.filter(|path| path.extension().is_some_and(|found| found == ending)).collect()
    }

    /// The single files, and the contents in packs.
    fn count(folder: &Path) -> (usize, usize) {
        let said = run(folder, &["count-objects", "-v"]);
        let found: Vec<usize> = said.lines().filter_map(|line| line.split_once(": ")?.1.parse().ok()).collect();
        (found[0], found[2])
    }

    /// Where the number of bytes before the content changes, and where its number of bits does.
    #[test]
    fn git_reads_a_content_of_each_length() {
        let (_sandbox, folder, repo) = repository("object_pack_lengths");
        let (odb, cancel) = (repo.odb().unwrap(), Cancel::new());
        let pack = ObjectPack::new(&repo, &cancel).unwrap();
        let edges = [0, 1, 15, 16, 2047, 2048, 262_143, 262_144, LARGEST];
        let lengths = edges.into_iter().chain(100..200);
        let contents: Vec<Vec<u8>> =
            lengths.map(|length| (0..length).map(|at| (at * at % 251) as u8).collect()).collect();
        let ids: Vec<Stored> = contents.iter().map(|content| pack.add(&odb, content).unwrap()).collect();
        assert!(ids.iter().all(|id| id.is_in_a_pack() && !odb.exists_ext(id.id(), OdbLookupFlags::NO_REFRESH)));
        let kept = pack.finish(&odb).unwrap().expect("a pack");
        assert_eq!(packs(&folder, "keep").len(), 1);
        for (id, content) in ids.iter().zip(&contents) {
            assert_eq!(odb.read(id.id()).unwrap().data(), content);
            assert_eq!(run(&folder, &["cat-file", "-s", &id.id().to_string()]).trim(), content.len().to_string());
        }
        run(&folder, &["verify-pack", &packs(&folder, "idx")[0].to_string_lossy()]);
        run(&folder, &["fsck", "--strict", "--no-dangling"]);
        drop(kept);
        assert_eq!((packs(&folder, "keep").len(), packs(&folder, "pack").len()), (0, 1));
    }

    #[test]
    fn what_is_more_than_the_memory_holds_goes_into_a_pack_of_its_own() {
        let (_sandbox, folder, repo) = repository("object_pack_several");
        let (odb, cancel) = (repo.odb().unwrap(), Cancel::new());
        let pack = ObjectPack { held: 9000, ..ObjectPack::new(&repo, &cancel).unwrap() };
        let contents: Vec<String> = (0..500).map(|number| format!("{number}\n").repeat(20)).collect();
        // (several threads, and each content twice)
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    let repo = git2::Repository::open(&folder).unwrap();
                    let odb = repo.odb().unwrap();
                    for content in &contents {
                        assert!(pack.add(&odb, content.as_bytes()).unwrap().is_in_a_pack());
                    }
                });
            }
        });
        let before = packs(&folder, "pack").len();
        assert!(before > 0);
        let kept = pack.finish(&odb).unwrap().expect("packs");
        let found = packs(&folder, "idx");
        assert!(found.len() > 1 && packs(&folder, "keep").len() == found.len(), "{found:?}");
        let all = run(&folder, &["cat-file", "--batch-all-objects", "--batch-check"]);
        assert_eq!(all.lines().count(), contents.len());
        for index in found {
            run(&folder, &["verify-pack", &index.to_string_lossy()]);
        }
        drop(kept);
        assert_eq!(packs(&folder, "keep").len(), 0);
    }

    /// A content of this length. `rests`: one that can't be compressed.
    fn content(number: usize, length: usize, rests: bool) -> Vec<u8> {
        let mut state = number as u64 + 1;
        let mut next = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (state >> 56) as u8
        };
        if rests {
            (0..length).map(|_| next()).collect()
        } else {
            format!("{number}\n").bytes().cycle().take(length).collect()
        }
    }

    /// Never more is held than the border, and a pack begins only where [`AT_LEAST`] are held at the same time.
    #[test]
    fn a_few_large_contents_are_neither_held_nor_a_pack() {
        const FIT: usize = 65;
        // (so many large ones, then so many small ones; and how many of all go into a pack)
        for (large, small, packed) in
            [(80, 0, 0), (120, 0, 0), (300, 0, 0), (70, 100, 70 - FIT + 100), (70, 90, 0), (0, 400, 400)]
        {
            let (_sandbox, folder, repo) = repository("object_pack_few_large");
            let (odb, cancel) = (repo.odb().unwrap(), Cancel::new());
            let held = FIT * 4000 + 2000;
            let pack = ObjectPack { held, ..ObjectPack::new(&repo, &cancel).unwrap() };
            let content = |number| content(number, if number < large { 4000 } else { 100 }, number.is_multiple_of(2));
            let ids: Vec<Oid> =
                (0..large + small).map(|number| pack.add(&odb, &content(number)).unwrap().id()).collect();
            let most = lock(&pack.waiting).0.most;
            let what = format!("{large} large contents and {small} small ones");
            assert!(most <= held && (large < FIT || most >= FIT * 4000), "{what}: {most}");
            assert_eq!(pack.finish(&odb).unwrap().is_some(), packed > 0, "{what}");
            assert_eq!(count(&folder), (large + small - packed, packed), "{what}");
            for (number, id) in ids.iter().enumerate() {
                assert_eq!(repo.odb().unwrap().read(*id).unwrap().data(), content(number), "{what}");
            }
            run(&folder, &["fsck", "--strict", "--no-dangling"]);
        }
    }

    /// The same with the real border.
    #[test]
    fn the_most_that_is_held() {
        let (_sandbox, folder, repo) = repository("object_pack_most");
        let (odb, cancel) = (repo.odb().unwrap(), Cancel::new());
        let pack = ObjectPack::new(&repo, &cancel).unwrap();
        for number in 0..170 {
            pack.add(&odb, &content(number, if number < 70 { LARGEST - 1 } else { 4000 }, number.is_multiple_of(2)))
                .unwrap();
        }
        let most = lock(&pack.waiting).0.most;
        println!("the most that was held: {:.1} MB", most as f64 / 1e6);
        assert!(most <= HELD && most > HELD - LARGEST, "{most}");
        assert!(pack.finish(&odb).unwrap().is_some());
        assert_eq!(count(&folder), (64, 106));
    }

    /// The first one that fails is told, whichever thread has it; and nobody begins with another one then.
    #[test]
    fn of_several_failures_the_first_is_told() {
        let held =
            |number: usize| Held { id: Oid::from_bytes(&[0; 20]).unwrap(), bytes: vec![number as u8], is_plain: true };
        for _ in 0..20 {
            let (left, done) = (Left::new((0..90).map(held).collect()), Mutex::new(Vec::new()));
            let work = |held: &Held| {
                let number = held.bytes[0];
                lock(&done).push(number);
                if number % 7 == 5 { Err(anyhow::anyhow!("{number}")) } else { Ok(()) }
            };
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| left.each(&Cancel::new(), work));
                }
            });
            assert_eq!(left.end().unwrap_err().to_string(), "5");
            let done = lock(&done);
            assert!((0..=5).all(|number| done.contains(&number)) && done.len() < 90, "{done:?}");
        }
    }

    #[test]
    fn after_a_cancel_nothing_more_is_done() {
        let held =
            |number: usize| Held { id: Oid::from_bytes(&[0; 20]).unwrap(), bytes: vec![number as u8], is_plain: true };
        let (left, cancel) = (Left::new((0..90).map(held).collect()), Cancel::new());
        let done = Mutex::new(0);
        let work = |held: &Held| {
            if held.bytes[0] == 10 {
                cancel.cancel();
            }
            *lock(&done) += 1;
            Ok(())
        };
        left.each(&cancel, work);
        left.each(&cancel, work);
        assert_eq!(*lock(&done), 11);
        assert!(crate::is_cancelled(&left.end().unwrap_err()));
    }

    #[test]
    fn a_few_contents_become_files() {
        let (_sandbox, folder, repo) = repository("object_pack_few");
        let (odb, cancel) = (repo.odb().unwrap(), Cancel::new());
        let pack = ObjectPack::new(&repo, &cancel).unwrap();
        let ids: Vec<Stored> = (1..AT_LEAST).map(|at| pack.add(&odb, format!("{at}").as_bytes()).unwrap()).collect();
        assert!(pack.finish(&odb).unwrap().is_none());
        assert!(packs(&folder, "pack").is_empty());
        for id in ids {
            assert!(id.in_a_file().is_written() && odb.exists(id.id()));
        }
        assert!(run(&folder, &["count-objects"]).starts_with(&format!("{} objects", AT_LEAST - 1)));
    }
}
