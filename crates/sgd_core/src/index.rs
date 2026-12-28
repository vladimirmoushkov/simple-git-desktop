//! Git's index file, read-only (port of `GitIndexFile.cs` and `IndexCache.cs`): versions 2, 3 and 4, with
//! the ids of either object format.
//! It never writes and never takes the index lock.

use crate::object_id::{Format, IdHead, IdTail};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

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
        let left_out_rules = Default::default();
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

/// Version and entry count from the 12-byte header of `.git/index` (C#: `GitIndexFile.ReadHeader`).
pub(crate) fn read_index_header(path: &Path) -> Option<(u32, usize)> {
    let mut file = crate::held_file::open(path).ok()?;
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != b"DIRC" {
        return None;
    }
    let version = u32::from_be_bytes(header[4..8].try_into().unwrap());
    let count = u32::from_be_bytes(header[8..12].try_into().unwrap());
    ((2..=4).contains(&version) && count <= i32::MAX as u32).then_some((version, count as usize))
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
    let mut index = match ids {
        Format::Sha1 => parse::<{ Format::Sha1.raw_len() }>(&data, ids, stops),
        Format::Sha256 => parse::<{ Format::Sha256.raw_len() }>(&data, ids, stops),
    }?;
    index.is_whole = checksum_is_right(&data, ids, stops)?;
    index.timestamp = before
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_secs() as i64);
    Some(index)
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
        if version == 4 {
            // Prefix compression: varint N = bytes to drop from the previous path, then a NUL-terminated suffix.
            let strip = read_offset_varint(data, &mut offset)? as usize;
            if strip > previous.len() {
                return None;
            }
            let terminator = data[offset..end].iter().position(|b| *b == 0)?;
            let mut bytes = previous[..previous.len() - strip].to_vec();
            bytes.extend_from_slice(&data[offset..offset + terminator]);
            offset += terminator + 1;
            name = String::from_utf8_lossy(&bytes).into_owned();
            invalid_text = std::str::from_utf8(&bytes).is_err();
            previous = bytes;
        } else {
            let terminator = data[offset..end].iter().position(|b| *b == 0)?;
            let raw = &data[offset..offset + terminator];
            name = String::from_utf8_lossy(raw).into_owned();
            invalid_text = std::str::from_utf8(raw).is_err();
            // Entries are padded with 1..8 NULs to a multiple of eight bytes.
            offset = start + ((offset - start + terminator + 8) & !7);
            if offset > end {
                return None;
            }
        }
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
    let left_out_rules = Default::default();
    let index =
        IndexFile { version, ids, entries, id_tails, extensions, trees, timestamp: 0, is_whole: false, left_out_rules };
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
