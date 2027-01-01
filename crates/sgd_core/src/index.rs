//! Git's index file, read-only (port of `GitIndexFile.cs` and `IndexCache.cs`): versions 2, 3 and 4, with
//! the ids of either object format.
//! It never writes and never takes the index lock.

use crate::folded_names::FoldedPaths;
use crate::native_write::path_rules::is_invalid_name;
use crate::object_id::{Format, IdHead, IdTail};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// One index entry as stored in `.git/index` (only the fields the read paths need).
#[derive(Clone)]
pub(crate) struct IndexEntry {
    pub path: String,
    pub mode: u32,
    /// The entry's id, whole for SHA-1; `IndexFile::oid` gives it for either format.
    id: IdHead,
    /// Where the rest of a SHA-256 id is in `IndexFile::id_tails`.
    tail: u32,
    pub stage: u8,
    pub assume_valid: bool,
    pub skip_worktree: bool,
    pub intent_to_add: bool,
    /// The name is not valid UTF-8: `path` holds it with U+FFFD for the bytes that are not text.
    pub invalid_text: bool,
    /// What the file looked like when the entry was written (`struct stat_data`): the change and
    /// modification times, the size (modulo 2^32), and the numbers Git also compares on Unix.
    pub stat: StatData,
}

/// An index can have a million entries: a field more must not go unnoticed.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<IndexEntry>() == 96);

/// The stat fields of an index entry, as Git keeps them.
#[derive(Clone, Copy, Default)]
#[cfg_attr(not(unix), allow(dead_code))] // dev, ino, uid and gid are compared on Unix only
pub(crate) struct StatData {
    pub ctime: u32,
    pub mtime: u32,
    /// The parts below a second, which every writer of an index stores and libgit2 compares.
    pub ctime_nanos: u32,
    pub mtime_nanos: u32,
    pub dev: u32,
    pub ino: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u32,
}

impl IndexEntry {
    pub fn is_regular_file(&self) -> bool {
        self.mode == 0o100644 || self.mode == 0o100755
    }
}

pub(crate) struct IndexFile {
    #[allow(dead_code)]
    pub version: u32,
    ids: Format,
    /// Sorted by path bytes, then stage.
    pub entries: Vec<IndexEntry>,
    /// The part of each id that has no room in its entry; empty for SHA-1.
    id_tails: Vec<IdTail>,
    /// Four-letter signatures of the extensions after the entries (TREE, link, sdir, UNTR ...).
    pub extensions: Vec<String>,
    /// What the `TREE` extension holds; empty without one, and with two.
    trees: Vec<u8>,
    /// The seconds of the index file's own modification time when it was read (0 when unknown): an entry whose file
    /// changed in that second or later is "racy", and Git compares its content.
    pub timestamp: i64,
    /// The checksum at its end is right, or left out (`index.skipHash`). Git does not look at it when it reads.
    pub is_whole: bool,
    left_out_rules: std::sync::OnceLock<Vec<usize>>,
    /// See [`IndexFile::folded`]. It belongs to this reading of the file: another one has a table of its own.
    folded: std::sync::OnceLock<FoldedPaths>,
}

/// A sparse index keeps a folder outside the sparse checkout as one entry (mode 040000, a path ending in `/`, the id
/// of the folder's tree). Git expands such an entry into its files (marked skip-worktree) before it answers about a
/// path inside it; this does the same, in memory, for the folders that contain one of `paths`, and leaves the other
/// folders collapsed. Returns `index` itself when nothing needs expanding. None: a tree could not be read, or its
/// ids are not of the index's format.
pub(crate) fn expand_sparse_dirs(
    repo: &git2::Repository,
    index: &Arc<IndexFile>,
    paths: &[&str],
) -> Option<Arc<IndexFile>> {
    if !index.has_extension("sdir") {
        return Some(index.clone());
    }
    let inside = |entry: &IndexEntry| {
        entry.mode == 0o040000 && entry.path.ends_with('/') && paths.iter().any(|path| path.starts_with(&entry.path))
    };
    if !index.entries.iter().any(inside) {
        return Some(index.clone());
    }
    let mut entries = Vec::with_capacity(index.entries.len());
    let mut id_tails = index.id_tails.clone();
    for entry in &index.entries {
        if !inside(entry) {
            entries.push(entry.clone());
            continue;
        }
        let tree = repo.find_tree(index.oid(entry).ok()?).ok()?;
        let mut failed = false;
        tree.walk(git2::TreeWalkMode::PreOrder, |root, item| {
            if item.kind() == Some(git2::ObjectType::Tree) {
                return git2::TreeWalkResult::Ok;
            }
            let Some((id, tail)) = index.ids.split(item.id().as_bytes()) else {
                failed = true;
                return git2::TreeWalkResult::Abort;
            };
            let mut name = entry.path.as_bytes().to_vec();
            name.extend_from_slice(root.as_bytes());
            name.extend_from_slice(item.name_bytes());
            entries.push(IndexEntry {
                invalid_text: std::str::from_utf8(&name).is_err(),
                path: String::from_utf8_lossy(&name).into_owned(),
                mode: item.filemode() as u32,
                id,
                tail: keep_tail(&mut id_tails, tail),
                stage: 0,
                assume_valid: false,
                skip_worktree: true,
                intent_to_add: false,
                stat: StatData::default(),
            });
            git2::TreeWalkResult::Ok
        })
        .ok()?;
        if failed {
            return None;
        }
    }
    Some(Arc::new(IndexFile {
        version: index.version,
        ids: index.ids,
        entries,
        id_tails,
        extensions: index.extensions.clone(),
        trees: Vec::new(),
        timestamp: index.timestamp,
        is_whole: index.is_whole,
        left_out_rules: Default::default(),
        folded: Default::default(),
    }))
}

/// Puts the rest of an id into the file's table and says where it is (0, which nobody reads, for SHA-1).
fn keep_tail(tails: &mut Vec<IdTail>, tail: Option<IdTail>) -> u32 {
    let Some(tail) = tail else { return 0 };
    tails.push(tail);
    (tails.len() - 1) as u32
}

impl IndexFile {
    /// The index of a repository where nothing was staged yet: there is no file.
    pub fn empty(ids: Format) -> IndexFile {
        let (entries, id_tails, extensions) = (Vec::new(), Vec::new(), Vec::new());
        let (left_out_rules, folded) = Default::default();
        let trees = Vec::new();
        IndexFile {
            version: 2,
            ids,
            entries,
            id_tails,
            extensions,
            trees,
            timestamp: 0,
            is_whole: true,
            left_out_rules,
            folded,
        }
    }

    /// The places of the `.gitignore` files that a sparse checkout left out. Looked for once: who asks about the ignore rules
    /// again, and has the same file from the [`IndexCache`], need not go through the entries again.
    pub fn left_out_ignore_files(&self) -> &[usize] {
        self.left_out_rules.get_or_init(|| {
            let is_one = |entry: &IndexEntry| {
                entry.skip_worktree
                    && entry
                        .path
                        .strip_suffix(".gitignore")
                        .is_some_and(|folder| folder.is_empty() || folder.ends_with('/'))
            };
            (0..self.entries.len()).filter(|at| is_one(&self.entries[*at])).collect()
        })
    }

    /// The names whatever their capitals, as Git asks for them with `core.ignorecase`. Made once, when somebody asks: who has the
    /// same file from the [`IndexCache`] has the table, too. (Nobody edits an index that was read: it is shared.)
    fn folded(&self) -> &FoldedPaths {
        self.folded.get_or_init(|| FoldedPaths::of(self.entries.len() as u32, |place| self.path_at(place)))
    }

    fn path_at(&self, place: u32) -> &[u8] {
        self.entries[place as usize].path.as_bytes()
    }

    /// The place of the entry of this name, whatever its capitals and its stage; of several, the one that comes first in an index file.
    pub fn place_in_any_capitals(&self, path: &str) -> Option<usize> {
        self.folded().file(path.as_bytes(), |place| self.path_at(place)).map(|place| place as usize)
    }

    /// Whether an entry is below the folder of this name, whatever its capitals.
    pub fn is_below_in_any_capitals(&self, folder: &str) -> bool {
        self.folded().is_below(folder.as_bytes(), self.entries.len() as u32, |place| self.path_at(place))
    }

    /// The entries whose name is in the index in other capitals, too, in their order.
    pub fn in_several_capitals(&self) -> impl Iterator<Item = &IndexEntry> {
        self.folded().with_other_spellings().map(|place| &self.entries[place as usize])
    }

    /// The object id of an entry of this file.
    pub fn oid(&self, entry: &IndexEntry) -> Result<git2::Oid, git2::Error> {
        self.ids.join(&entry.id, self.id_tails.get(entry.tail as usize))
    }

    /// Binary search for the stage-0 entry of `path` (entries are sorted by path bytes, then stage).
    pub fn find(&self, path: &str) -> Option<&IndexEntry> {
        let target = path.as_bytes();
        let (mut low, mut high) = (0i64, self.entries.len() as i64 - 1);
        while low <= high {
            let mut middle = (low + high) >> 1;
            match self.entries[middle as usize].path.as_bytes().cmp(target) {
                std::cmp::Ordering::Equal => {
                    // Entries for one path are ordered by stage; walk back to stage 0 if present.
                    while middle > 0 && self.entries[middle as usize - 1].path == path {
                        middle -= 1;
                    }
                    let entry = &self.entries[middle as usize];
                    return if entry.stage == 0 { Some(entry) } else { None };
                }
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle - 1,
            }
        }
        None
    }

    /// The trees that the program which wrote the file remembered for whole folders. They can be wrong, and nothing in the file
    /// tells: what is written to the repository is never made from them (`native_write::index_tree` proves them first).
    /// None without the extension, and when it is cut off, has more behind it or names a folder twice.
    pub fn remembered_trees(&self) -> Option<crate::cache_tree::Nodes<'_>> {
        let mut at = 0;
        let nodes = crate::cache_tree::parse(&self.trees, &mut at, self.ids.raw_len())?;
        (at == self.trees.len() && !nodes.has_a_folder_twice()).then_some(nodes)
    }

    pub fn has_extension(&self, signature: &str) -> bool {
        self.extensions.iter().any(|e| e == signature)
    }
}

/// What one state of the index file is told from another by. Length and write time are not enough: two writes within one tick of
/// the file system's clock have the same time, and staging one file and unstaging another leaves the same length. The checksum
/// at the end of the file is another one after every write, but `index.skipHash` leaves zeros there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IndexStamp {
    length: u64,
    modified: SystemTime,
    /// See `native_lfs::change_stamp`.
    changed: Option<i128>,
    /// On Unix the file's number: whoever writes an index puts a new file in the place of the old one.
    number: u64,
    /// The last bytes, which hold the checksum of either object format.
    end: [u8; IndexStamp::END],
}

impl IndexStamp {
    const END: usize = 32;

    /// Whether the file ends with a checksum. (The shorter one has 20 bytes.)
    pub fn has_checksum(&self) -> bool {
        self.end[IndexStamp::END - 20..].iter().any(|byte| *byte != 0)
    }

    /// Whether no later state of the file can have this stamp, when what it holds is read at `begun` or later. Without a checksum
    /// the file has to be older than `begun` by more than a tick of any clock: a write after the reading then moves the times.
    pub fn is_certain(&self, begun: SystemTime) -> bool {
        use crate::native_lfs::{RACY_MARGIN, change_is_settled};
        self.has_checksum()
            || self.modified.checked_add(RACY_MARGIN).is_some_and(|settled| settled <= begun)
                && self.changed.is_none_or(|changed| change_is_settled(changed, begun))
    }
}

/// One opening of the file and one read of its last bytes. None when it is not there or cannot be read.
pub(crate) fn index_stamp(path: &Path) -> Option<IndexStamp> {
    use std::io::{Seek, SeekFrom};
    let mut file = crate::held_file::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    let length = metadata.len();
    let mut end = [0u8; IndexStamp::END];
    let there = length.min(IndexStamp::END as u64) as usize;
    file.seek(SeekFrom::Start(length - there as u64)).ok()?;
    file.read_exact(&mut end[IndexStamp::END - there..]).ok()?;
    #[cfg(unix)]
    let (changed, number) =
        (crate::native_lfs::change_stamp(path, &metadata), std::os::unix::fs::MetadataExt::ino(&metadata));
    #[cfg(windows)]
    let (changed, number) = (crate::native_lfs::change_stamp_of(&file), 0);
    #[cfg(not(any(unix, windows)))]
    let (changed, number) = (None, 0);
    Some(IndexStamp { length, modified: metadata.modified().ok()?, changed, number, end })
}

/// The "offset encoding" of gitformat-pack(5): big-endian groups of seven bits with an implicit +1 per continuation.
pub(crate) fn read_offset_varint(data: &[u8], offset: &mut usize) -> Option<u64> {
    let mut value = (*data.get(*offset)? & 0x7F) as u64;
    loop {
        let byte = *data.get(*offset)?;
        *offset += 1;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        if value > i32::MAX as u64 {
            return None;
        }
        value = ((value + 1) << 7) | (*data.get(*offset)? & 0x7F) as u64;
    }
}

/// Reads every entry of an index whose repository has ids of the format (the file does not say it). None for unknown formats or a torn read (C#: `GitIndexFile.Read`).
pub(crate) fn read_index(path: &Path, ids: Format) -> Option<IndexFile> {
    read_index_unless(path, ids, &|| false)
}

/// The same; None also as soon as `stops` says so, which is asked all along (a million entries take most of a second).
pub(crate) fn read_index_unless(path: &Path, ids: Format, stops: &dyn Fn() -> bool) -> Option<IndexFile> {
    let before = std::fs::metadata(path).ok()?;
    let data = crate::held_file::read(path).ok()?;
    let after = std::fs::metadata(path).ok()?;
    if before.len() != data.len() as u64
        || after.len() != before.len()
        || after.modified().ok()? != before.modified().ok()?
    {
        return None;
    }
    let mut index = match data.len() < BYTES_FOR_A_THREAD {
        true => entries_then_checksum(&data, ids, stops),
        false => {
            let checksum = |stops: &dyn Fn() -> bool| checksum_is_right(&data, ids, stops);
            entries_beside_checksum(&data, ids, stops, std::thread::Builder::new(), checksum)
        }
    }?;
    index.timestamp = before
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_secs() as i64);
    Some(index)
}

/// From this size of an index on its checksum is computed beside the reading of its entries: about 11,000 to 12,000 files, fewer
/// with longer paths. On a quiet computer, as a person's mostly is, a reading of 15,000 files took two fifths less time with SHA-1
/// ids and a sixth less with SHA-256. On one that is busy with other work the second thread waits for a core: up to 20,000 files a
/// reading took some tenths of a millisecond longer, now and then several, and from 50,000 on it was a gain there too.
pub(crate) const BYTES_FOR_A_THREAD: usize = 1 << 20;

/// The entries, and whether the checksum at the end of the file is right. None when the entries cannot be read, whatever the
/// checksum is, and when `stops` says so.
fn entries_then_checksum(data: &[u8], ids: Format, stops: &dyn Fn() -> bool) -> Option<IndexFile> {
    let mut index = entries_of(data, ids, stops)?;
    index.is_whole = checksum_is_right(data, ids, stops)?;
    Some(index)
}

#[cfg(test)]
thread_local! {
    /// How many threads were started for the checksums of the indexes that this one has read.
    static CHECKSUM_THREADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The same answer, after both have ended: no entry is handed out before the checksum has its answer. This thread reads the
/// entries and asks `stops`, which only it may; the one that `builder` starts computes the checksum. When none can be started, this
/// one does both. A panic of the other goes on here, as if there were one thread.
fn entries_beside_checksum(
    data: &[u8],
    ids: Format,
    stops: &dyn Fn() -> bool,
    builder: std::thread::Builder,
    checksum: impl FnOnce(&dyn Fn() -> bool) -> Option<bool> + Send,
) -> Option<IndexFile> {
    let is_over = AtomicBool::new(false);
    let (index, is_right) = std::thread::scope(|scope| {
        let (is_running, ended) = std::sync::mpsc::channel::<()>();
        let sum = || {
            // (dropped when the thread ends, however it ends: whoever waits goes on at once)
            let _is_running = is_running;
            checksum(&|| is_over.load(Ordering::Relaxed))
        };
        let Ok(sum) = builder.spawn_scoped(scope, sum) else {
            return (entries_then_checksum(data, ids, stops), None);
        };
        #[cfg(test)]
        CHECKSUM_THREADS.set(CHECKSUM_THREADS.get() + 1);
        let mut index = entries_of(data, ids, stops);
        while index.is_some() {
            if stops() {
                index = None;
            } else if ended.recv_timeout(ASK_AGAIN) != Err(RecvTimeoutError::Timeout) {
                break;
            }
        }
        // (nobody waits for a checksum that is not needed any more)
        is_over.store(index.is_none(), Ordering::Relaxed);
        let is_right = sum.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        (index, Some(is_right))
    });
    let mut index = index?;
    if let Some(is_right) = is_right {
        index.is_whole = is_right?;
    }
    Some(index)
}

/// How often someone who may be told to stop asks while only the checksum is waited for.
const ASK_AGAIN: Duration = Duration::from_millis(2);

fn entries_of(data: &[u8], ids: Format, stops: &dyn Fn() -> bool) -> Option<IndexFile> {
    match ids {
        Format::Sha1 => parse::<{ Format::Sha1.raw_len() }>(data, ids, stops),
        Format::Sha256 => parse::<{ Format::Sha256.raw_len() }>(data, ids, stops),
    }
}

fn checksum_is_right(data: &[u8], ids: Format, stops: &dyn Fn() -> bool) -> Option<bool> {
    let (content, sum) = data.split_at(data.len() - ids.raw_len());
    Some(sum.iter().all(|byte| *byte == 0) || *ids.file_digest_unless(content, stops)? == *sum)
}

/// `ID` is the format's raw length, decided once for the whole file and not for each entry.
fn parse<const ID: usize>(data: &[u8], ids: Format, stops: &dyn Fn() -> bool) -> Option<IndexFile> {
    if data.len() < 12 + ID || &data[..4] != b"DIRC" {
        return None;
    }
    let version = u32::from_be_bytes(data[4..8].try_into().ok()?);
    let count = u32::from_be_bytes(data[8..12].try_into().ok()?) as usize;
    if !(2..=4).contains(&version) {
        return None;
    }
    let end = data.len() - ID;
    let mut entries = Vec::with_capacity(count.min(1 << 22));
    let mut id_tails = Vec::with_capacity(if ID > size_of::<IdHead>() { count.min(1 << 22) } else { 0 });
    let mut offset = 12usize;
    let mut previous: Vec<u8> = Vec::new();
    let mut needs_extension = false;
    for at in 0..count {
        if at % 4096 == 0 && stops() {
            return None;
        }
        let start = offset;
        if offset + 40 + ID + 2 > end {
            return None;
        }
        let mode = u32::from_be_bytes(data[offset + 24..offset + 28].try_into().ok()?);
        let word = |at: usize| u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
        let stat = StatData {
            ctime: word(offset),
            mtime: word(offset + 8),
            ctime_nanos: word(offset + 4),
            mtime_nanos: word(offset + 12),
            dev: word(offset + 16),
            ino: word(offset + 20),
            uid: word(offset + 28),
            gid: word(offset + 32),
            size: word(offset + 36),
        };
        let (id, rest) = data[offset + 40..offset + 40 + ID].split_first_chunk()?;
        let tail = if ID > size_of::<IdHead>() { keep_tail(&mut id_tails, rest.try_into().ok()) } else { 0 };
        offset += 40 + ID;
        let flags = u16::from_be_bytes(data[offset..offset + 2].try_into().ok()?);
        offset += 2;
        let mut extended = 0u16;
        if flags & 0x4000 != 0 {
            if version < 3 {
                return None;
            }
            extended = u16::from_be_bytes(data.get(offset..offset + 2)?.try_into().ok()?);
            offset += 2;
        }
        let name: String;
        let invalid_text: bool;
        // (a folder of a sparse index is an entry that ends in a slash, and what a split index replaces has no name: who reads
        // such an index refuses it by the extension)
        let is_folder = mode & 0o170000 == 0o040000;
        // (`from`: the folders before it are those of a name that was looked at)
        let is_name = |name: &[u8], from: usize| {
            let end = name.len() - usize::from(is_folder && name.ends_with(b"/"));
            name.is_empty() || name.get(from..end).is_none_or(|rest| !is_invalid_name(rest, cfg!(windows)))
        };
        if version == 4 {
            // Prefix compression: varint N = bytes to drop from the previous path, then a NUL-terminated suffix.
            let strip = read_offset_varint(data, &mut offset)? as usize;
            if strip > previous.len() {
                return None;
            }
            let terminator = data[offset..end].iter().position(|b| *b == 0)?;
            let kept = &previous[..previous.len() - strip];
            let mut bytes = Vec::with_capacity(kept.len() + terminator);
            bytes.extend_from_slice(kept);
            // (what Windows asks goes by the whole name)
            let known = memchr::memrchr(b'/', kept).filter(|_| !cfg!(windows)).map_or(0, |at| at + 1);
            bytes.extend_from_slice(&data[offset..offset + terminator]);
            offset += terminator + 1;
            if !is_name(&bytes, known) {
                return None;
            }
            name = String::from_utf8_lossy(&bytes).into_owned();
            invalid_text = std::str::from_utf8(&bytes).is_err();
            previous = bytes;
        } else {
            let terminator = data[offset..end].iter().position(|b| *b == 0)?;
            let raw = &data[offset..offset + terminator];
            if !is_name(raw, 0) {
                return None;
            }
            name = String::from_utf8_lossy(raw).into_owned();
            invalid_text = std::str::from_utf8(raw).is_err();
            // Entries are padded with 1..8 NULs to a multiple of eight bytes.
            offset = start + ((offset - start + terminator + 8) & !7);
            if offset > end {
                return None;
            }
        }
        needs_extension |= is_folder || name.is_empty();
        entries.push(IndexEntry {
            path: name,
            mode,
            id: *id,
            tail,
            stage: ((flags >> 12) & 3) as u8,
            assume_valid: flags & 0x8000 != 0,
            skip_worktree: extended & 0x4000 != 0,
            intent_to_add: extended & 0x2000 != 0,
            invalid_text,
            stat,
        });
    }
    let (mut extensions, mut trees) = (Vec::new(), Vec::new());
    while offset + 8 <= end {
        let signature = String::from_utf8_lossy(&data[offset..offset + 4]).into_owned();
        let size = u32::from_be_bytes(data[offset + 4..offset + 8].try_into().ok()?) as usize;
        if size > end - offset - 8 {
            return None;
        }
        if signature == "TREE" {
            let is_second = extensions.contains(&signature);
            trees = if is_second { Vec::new() } else { data[offset + 8..offset + 8 + size].to_vec() };
        }
        extensions.push(signature);
        offset += 8 + size;
    }
    if needs_extension && !extensions.iter().any(|extension| extension == "link" || extension == "sdir") {
        return None;
    }
    let index = IndexFile {
        version,
        ids,
        entries,
        id_tails,
        extensions,
        trees,
        timestamp: 0,
        is_whole: false,
        left_out_rules: Default::default(),
        folded: Default::default(),
    };
    (offset == end).then_some(index)
}

/// Parsed indexes by path, reused while the file is the same (`index_stamp`; C#: `IndexCache`).
#[derive(Default)]
pub(crate) struct IndexCache {
    entries: Mutex<HashMap<PathBuf, (IndexStamp, Arc<IndexFile>)>>,
}

impl IndexCache {
    pub fn read(&self, path: &Path, ids: Format) -> Option<Arc<IndexFile>> {
        self.read_unless(path, ids, &|| false)
    }

    /// The same for one who may be told to stop meanwhile: None then, too.
    pub fn read_unless(&self, path: &Path, ids: Format, stops: &dyn Fn() -> bool) -> Option<Arc<IndexFile>> {
        self.read_at_unless(path, ids, index_stamp(path)?, stops)
    }

    /// The same for a file whose stamp was taken just now. None when the file is not that one any more.
    pub fn read_at(&self, path: &Path, ids: Format, stamp: IndexStamp) -> Option<Arc<IndexFile>> {
        self.read_at_unless(path, ids, stamp, &|| false)
    }

    fn read_at_unless(
        &self,
        path: &Path,
        ids: Format,
        stamp: IndexStamp,
        stops: &dyn Fn() -> bool,
    ) -> Option<Arc<IndexFile>> {
        let begun = SystemTime::now();
        if let Some((cached, index)) = self.entries.lock().unwrap().get(path)
            && *cached == stamp
            && index.ids == ids
        {
            return Some(index.clone());
        }
        let index = Arc::new(read_index_unless(path, ids, stops)?);
        // The stamp must not have moved while parsing (read_index checks the file too).
        if index_stamp(path)? != stamp {
            return None;
        }
        if !stamp.is_certain(begun) {
            return Some(index);
        }
        let mut entries = self.entries.lock().unwrap();
        if entries.len() >= 4 {
            entries.clear();
        }
        entries.insert(path.to_path_buf(), (stamp, index.clone()));
        Some(index)
    }
}

#[cfg(test)]
mod side_by_side_tests {
    use super::*;
    use std::cell::Cell;

    /// An index with so many entries, and with the marks that make it version 3.
    fn made(ids: Format, entries: usize) -> Vec<u8> {
        // (tests that run beside each other ask for the same number)
        static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let number = MADE.fetch_add(1, Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("sgd-index-beside-{}-{number}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("index");
        let mut index = ids.open_index(&file).unwrap();
        for at in 0..entries {
            let entry = git2::IndexEntry {
                ctime: git2::IndexTime::new(1, 2),
                mtime: git2::IndexTime::new(3, 4),
                dev: 5,
                ino: at as u32,
                mode: 0o100644,
                uid: 6,
                gid: 7,
                file_size: 8,
                id: ids.parse(&format!("{:0width$x}", at + 1, width = ids.raw_len() * 2)).unwrap(),
                flags: 0,
                flags_extended: if at % 3 == 0 { 1 << 14 } else { 0 },
                path: format!("folder{}/file-{at:06}", at % 7).into_bytes(),
            };
            index.add(&entry).unwrap();
        }
        index.write().unwrap();
        let bytes = crate::held_file::read(&file).unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        bytes
    }

    fn beside(data: &[u8], ids: Format, stops: &dyn Fn() -> bool) -> Option<IndexFile> {
        entries_beside_checksum(data, ids, stops, std::thread::Builder::new(), |stops| {
            checksum_is_right(data, ids, stops)
        })
    }

    /// All of an answer that somebody can see.
    fn said(index: Option<IndexFile>) -> Option<(bool, usize, Vec<String>)> {
        index.map(|index| {
            let entry = |entry: &IndexEntry| {
                format!("{} {:?} {} {:o}", entry.path, index.oid(entry), entry.skip_worktree, entry.mode)
            };
            (index.is_whole, index.extensions.len(), index.entries.iter().map(entry).collect())
        })
    }

    /// Every damage has one answer in both ways and each time: what stops the entries counts before a wrong checksum.
    #[test]
    fn a_damaged_index_has_the_same_answer_with_the_checksum_beside_it() {
        for ids in [Format::Sha1, Format::Sha256] {
            let whole = made(ids, 3000);
            let end = whole.len() - ids.raw_len();
            let sum_anew = |bytes: &mut Vec<u8>| {
                let sum = ids.file_digest(&bytes[..end]);
                bytes[end..].copy_from_slice(&sum);
            };
            type Damage<'a> = (&'a str, &'a dyn Fn(&mut Vec<u8>), Option<bool>);
            let damages: [Damage<'_>; 9] = [
                ("none", &|_| {}, Some(true)),
                ("no checksum", &|bytes| bytes[end..].fill(0), Some(true)),
                ("the checksum", &|bytes| bytes[end] ^= 1, Some(false)),
                ("a time", &|bytes| bytes[12 + 3] ^= 1, Some(false)),
                ("the number of entries alone", &|bytes| (bytes[9] = 9, sum_anew(bytes)).1, None),
                ("the number of entries, and the checksum", &|bytes| bytes[9] = 9, None),
                ("the version, and the checksum", &|bytes| bytes[7] = 9, None),
                ("cut in the middle", &|bytes| bytes.truncate(end / 2), None),
                ("cut near the end", &|bytes| bytes.truncate(end - 5), None),
            ];
            for (what, damage, expected) in damages {
                let mut bytes = whole.clone();
                damage(&mut bytes);
                let one = said(entries_then_checksum(&bytes, ids, &|| false));
                assert_eq!(one.as_ref().map(|(is_whole, ..)| *is_whole), expected, "{ids:?}, {what}");
                for round in 0..200 {
                    assert!(said(beside(&bytes, ids, &|| false)) == one, "{ids:?}, {what}, round {round}");
                }
            }
        }
    }

    /// Told to stop at any of its questions it gives nothing back, also when the entries are read and only the checksum is waited
    /// for. (Its thread has ended by then: a scope does not end before.)
    #[test]
    fn a_reading_with_the_checksum_beside_it_stops_when_it_is_told_to() {
        const ENTRIES: usize = 20_000;
        let data = made(Format::Sha1, ENTRIES);
        let asked = Cell::new(0);
        let stops_at = |last: usize| {
            asked.set(0);
            let stops = || {
                asked.set(asked.get() + 1);
                asked.get() >= last
            };
            beside(&data, Format::Sha1, &stops).map(|index| index.entries.len())
        };
        assert_eq!(stops_at(usize::MAX), Some(ENTRIES));
        // (once for each 4,096 entries, and once before it waits)
        let at_least = ENTRIES.div_ceil(4096) + 1;
        assert!(asked.get() >= at_least, "{}", asked.get());
        for last in 1..=at_least {
            assert_eq!(stops_at(last), None, "{last}");
            assert_eq!(asked.get(), last, "nothing more is read");
        }
    }

    /// Where the system gives no thread, the index is read all the same. (No system has room for such a stack.)
    #[test]
    fn an_index_is_read_without_a_second_thread_too() {
        let huge = || std::thread::Builder::new().stack_size(1 << 60);
        assert!(huge().spawn(|| ()).is_err(), "this system starts such a thread");
        for ids in [Format::Sha1, Format::Sha256] {
            let mut bytes = made(ids, 100);
            for is_whole in [true, false] {
                let checksum = |_: &dyn Fn() -> bool| panic!("it has no thread");
                let read = entries_beside_checksum(&bytes, ids, &|| false, huge(), checksum).unwrap();
                assert_eq!((read.is_whole, read.entries.len()), (is_whole, 100), "{ids:?}");
                *bytes.last_mut().unwrap() ^= 1;
            }
        }
    }

    /// What the thread of the checksum panics with is what the caller sees, as when there was one thread.
    #[test]
    fn a_panic_of_the_checksum_goes_on_with_its_own_words() {
        let data = made(Format::Sha1, 3000);
        let read = || {
            let checksum = |_: &dyn Fn() -> bool| panic!("no checksum today");
            entries_beside_checksum(&data, Format::Sha1, &|| false, std::thread::Builder::new(), checksum).is_some()
        };
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)).unwrap_err();
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"no checksum today"));
    }

    #[test]
    fn only_a_large_index_has_a_second_thread() {
        let folder = std::env::temp_dir().join(format!("sgd-index-threads-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for ids in [Format::Sha1, Format::Sha256] {
            // (an entry of these has 88 and 96 bytes)
            for (entries, threads) in [(100, 0), (BYTES_FOR_A_THREAD / 100, 0), (BYTES_FOR_A_THREAD / 80, 1)] {
                let data = made(ids, entries);
                assert_eq!(data.len() >= BYTES_FOR_A_THREAD, threads == 1, "{ids:?}, {entries}: {}", data.len());
                let file = folder.join("index");
                std::fs::write(&file, data).unwrap();
                let before = CHECKSUM_THREADS.get();
                let index = read_index(&file, ids).unwrap();
                assert!(index.is_whole && index.entries.len() == entries, "{ids:?}, {entries}");
                assert_eq!(CHECKSUM_THREADS.get() - before, threads, "{ids:?}, {entries}");
            }
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;

    /// An index of `version` 2 or 4 whose checksum is left out (zeros), with these names and modes and one empty extension.
    /// `shares`: a name of version 4 takes from the one before what it can.
    fn bytes(names: &[(&str, u32)], version: u32, shares: bool, extension: &[u8]) -> Vec<u8> {
        let mut out = [b"DIRC".as_slice(), &version.to_be_bytes(), &(names.len() as u32).to_be_bytes()].concat();
        let mut last = "";
        for (name, mode) in names {
            let begun = out.len();
            out.extend([0; 24]);
            out.extend(mode.to_be_bytes());
            out.extend([0; 12]);
            out.extend([7; 20]);
            out.extend((name.len() as u16).to_be_bytes());
            if version == 4 {
                let kept = last.bytes().zip(name.bytes()).take_while(|(one, other)| shares && one == other).count();
                out.push((last.len() - kept) as u8);
                out.extend(&name.as_bytes()[kept..]);
                out.push(0);
                last = name;
            } else {
                out.extend(name.as_bytes());
                out.resize(begun + (out.len() - begun) / 8 * 8 + 8, 0);
            }
        }
        if !extension.is_empty() {
            out.extend(extension);
            out.extend(0u32.to_be_bytes());
        }
        out.extend([0; 20]);
        out
    }

    /// Which names an index can have: this reader and libgit2's, which the writes use, have one answer.
    #[test]
    fn both_readers_refuse_the_same_names() {
        const FILE: u32 = 0o100644;
        const FOLDER: u32 = 0o040000;
        let folder = std::env::temp_dir().join(format!("sgd-index-names-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("index");
        // the names | an extension | what this reader says, libgit2's
        type Row = (&'static [(&'static str, u32)], &'static str, bool, bool);
        let rows: [Row; 25] = [
            (&[("a", FILE), ("a/b", FILE)], "", true, true),
            (&[("...", FILE), ("a./..b", FILE), ("a/.b", FILE)], "", true, true),
            (&[("a", 0o160000)], "", true, true),
            (&[("a//b", FILE)], "", false, false),
            (&[("a/", FILE)], "", false, false),
            (&[("a/", 0o160000)], "", false, false),
            (&[("a/./b", FILE)], "", false, false),
            (&[("a/..", FILE)], "", false, false),
            (&[("..", FILE)], "", false, false),
            (&[(".", FILE)], "", false, false),
            (&[("a/b", FILE), ("a//b", FILE)], "", false, false),
            (&[("a/b", FILE), ("a/", FILE)], "", false, false),
            (&[("a/.b", FILE), ("a/.", FILE)], "", false, false),
            (&[("a/..b", FILE), ("a/..", FILE)], "", false, false),
            (&[("a/b/c", FILE), ("a/b/c/", FILE)], "", false, false),
            // a folder of a sparse index and a replaced entry of a split one: the extension says what it is
            (&[("a/", FOLDER)], "sdir", true, false),
            (&[("a/b/c", FILE), ("a/b/", FOLDER), ("a/b/c", FILE)], "sdir", true, false),
            (&[("a/b", FILE), ("a//", FOLDER)], "sdir", false, false),
            (&[("a/b/", FOLDER), ("a/b//c", FILE)], "sdir", false, false),
            (&[("", FILE), ("a", FILE)], "link", true, false),
            (&[("a/", FOLDER)], "", false, false),
            (&[("", FILE), ("a", FILE)], "", false, false),
            (&[("/", FOLDER)], "sdir", false, false),
            (&[("a//", FOLDER)], "sdir", false, false),
            (&[("", FOLDER)], "", false, false),
        ];
        for (names, extension, ours, of_libgit2) in rows {
            for (version, shares) in [(2, false), (4, false), (4, true)] {
                let bytes = bytes(names, version, shares, extension.as_bytes());
                let what = format!("version {version}, {shares}, {extension}: {names:?}");
                assert_eq!(entries_of(&bytes, Format::Sha1, &|| false).is_some(), ours, "{what}");
                std::fs::write(&file, &bytes).unwrap();
                let read = Format::Sha1.open_index(&file);
                assert_eq!(read.is_ok(), of_libgit2, "{what}");
                // (the extension is what it names then, or the writes would say that the index is damaged)
                let refused = read.err().map(|error| error.message().to_string()).unwrap_or_default();
                assert_eq!(refused.contains("invalid entry"), !ours, "{what}: {refused}");
                // and nobody adds a name to an index that could not be read again
                let mut index = Format::Sha1.new_index().unwrap();
                let added = names.iter().filter(|(_, mode)| *mode != FOLDER).try_for_each(|(name, mode)| {
                    let (time, id) = (git2::IndexTime::new(0, 0), git2::Oid::from_bytes(&[7; 20])?);
                    index.add(&git2::IndexEntry {
                        ctime: time,
                        mtime: time,
                        dev: 0,
                        ino: 0,
                        mode: *mode,
                        uid: 0,
                        gid: 0,
                        file_size: 0,
                        id,
                        flags: 0,
                        flags_extended: 0,
                        path: name.as_bytes().to_vec(),
                    })
                });
                let has_folder = names.iter().any(|(_, mode)| *mode == FOLDER);
                assert!(has_folder || added.is_ok() == of_libgit2, "{what}: {added:?}");
            }
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
