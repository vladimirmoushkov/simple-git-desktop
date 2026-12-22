//! Git's index file, read-only (port of `GitIndexFile.cs` and `IndexCache.cs`): versions 2, 3 and 4, SHA-1.
//! It never writes and never takes the index lock.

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
    pub id: [u8; 20],
    pub stage: u8,
    pub assume_valid: bool,
    pub skip_worktree: bool,
    pub intent_to_add: bool,
    /// The name is not valid UTF-8: `path` holds it with U+FFFD for the bytes that are not text.
    pub invalid_text: bool,
    /// What the file looked like when the entry was written (`struct stat_data`): the seconds of the change and
    /// modification times, the size (modulo 2^32), and the numbers Git also compares on Unix.
    pub stat: StatData,
}

/// The stat fields of an index entry, as Git keeps them (seconds only: Git's default compares no nanoseconds).
#[derive(Clone, Copy, Default)]
#[cfg_attr(not(unix), allow(dead_code))] // dev, ino, uid and gid are compared on Unix only
pub(crate) struct StatData {
    pub ctime: u32,
    pub mtime: u32,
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
    /// Sorted by path bytes, then stage.
    pub entries: Vec<IndexEntry>,
    /// Four-letter signatures of the extensions after the entries (TREE, link, sdir, UNTR ...).
    pub extensions: Vec<String>,
    /// The seconds of the index file's own modification time when it was read (0 when unknown): an entry whose file
    /// changed in that second or later is "racy", and Git compares its content.
    pub timestamp: i64,
}

/// A sparse index keeps a folder outside the sparse checkout as one entry (mode 040000, a path ending in `/`, the id
/// of the folder's tree). Git expands such an entry into its files (marked skip-worktree) before it answers about a
/// path inside it; this does the same, in memory, for the folders that contain one of `paths`, and leaves the other
/// folders collapsed. Returns `index` itself when nothing needs expanding. None: a tree could not be read, or the
/// repository's ids are not 20 bytes long (the entries hold SHA-1 ids).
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
    for entry in &index.entries {
        if !inside(entry) {
            entries.push(entry.clone());
            continue;
        }
        let tree = repo.find_tree(git2::Oid::from_bytes(&entry.id).ok()?).ok()?;
        let mut failed = false;
        tree.walk(git2::TreeWalkMode::PreOrder, |root, item| {
            if item.kind() == Some(git2::ObjectType::Tree) {
                return git2::TreeWalkResult::Ok;
            }
            let bytes = item.id();
            let bytes = bytes.as_bytes();
            if bytes.len() != 20 {
                failed = true;
                return git2::TreeWalkResult::Abort;
            }
            let mut name = entry.path.as_bytes().to_vec();
            name.extend_from_slice(root.as_bytes());
            name.extend_from_slice(item.name_bytes());
            let mut raw = [0u8; 20];
            raw.copy_from_slice(bytes);
            entries.push(IndexEntry {
                invalid_text: std::str::from_utf8(&name).is_err(),
                path: String::from_utf8_lossy(&name).into_owned(),
                mode: item.filemode() as u32,
                id: raw,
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
        entries,
        extensions: index.extensions.clone(),
        timestamp: index.timestamp,
    }))
}

impl IndexFile {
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

    pub fn has_extension(&self, signature: &str) -> bool {
        self.extensions.iter().any(|e| e == signature)
    }
}

/// Version and entry count from the 12-byte header of `.git/index` (C#: `GitIndexFile.ReadHeader`).
pub(crate) fn read_index_header(path: &Path) -> Option<(u32, usize)> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != b"DIRC" {
        return None;
    }
    let version = u32::from_be_bytes(header[4..8].try_into().unwrap());
    let count = u32::from_be_bytes(header[8..12].try_into().unwrap());
    ((2..=4).contains(&version) && count <= i32::MAX as u32).then_some((version, count as usize))
}

pub(crate) fn index_stamp(path: &Path) -> Option<(u64, SystemTime)> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

/// Git's "offset" varint (varint.c): big-endian groups of seven bits with an implicit +1 per continuation.
fn read_offset_varint(data: &[u8], offset: &mut usize) -> Option<u64> {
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

/// Reads every entry. None for unknown formats or a torn read (C#: `GitIndexFile.Read`).
pub(crate) fn read_index(path: &Path) -> Option<IndexFile> {
    let before = std::fs::metadata(path).ok()?;
    let data = std::fs::read(path).ok()?;
    let after = std::fs::metadata(path).ok()?;
    if before.len() != data.len() as u64
        || after.len() != before.len()
        || after.modified().ok()? != before.modified().ok()?
    {
        return None;
    }
    let mut index = parse(&data)?;
    index.timestamp = before
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_secs() as i64);
    Some(index)
}

fn parse(data: &[u8]) -> Option<IndexFile> {
    const ID: usize = 20;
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
    let mut offset = 12usize;
    let mut previous: Vec<u8> = Vec::new();
    for _ in 0..count {
        let start = offset;
        if offset + 40 + ID + 2 > end {
            return None;
        }
        let mode = u32::from_be_bytes(data[offset + 24..offset + 28].try_into().ok()?);
        let word = |at: usize| u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
        let stat = StatData {
            ctime: word(offset),
            mtime: word(offset + 8),
            dev: word(offset + 16),
            ino: word(offset + 20),
            uid: word(offset + 28),
            gid: word(offset + 32),
            size: word(offset + 36),
        };
        let mut id = [0u8; ID];
        id.copy_from_slice(&data[offset + 40..offset + 40 + ID]);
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
            id,
            stage: ((flags >> 12) & 3) as u8,
            assume_valid: flags & 0x8000 != 0,
            skip_worktree: extended & 0x4000 != 0,
            intent_to_add: extended & 0x2000 != 0,
            invalid_text,
            stat,
        });
    }
    let mut extensions = Vec::new();
    while offset + 8 <= end {
        let signature = String::from_utf8_lossy(&data[offset..offset + 4]).into_owned();
        let size = u32::from_be_bytes(data[offset + 4..offset + 8].try_into().ok()?) as usize;
        extensions.push(signature);
        if size > end - offset - 8 {
            return None;
        }
        offset += 8 + size;
    }
    (offset == end).then_some(IndexFile { version, entries, extensions, timestamp: 0 })
}

type Stamp = (u64, SystemTime);

/// Parsed indexes by path, reused while the file's length and write time are unchanged (C#: `IndexCache`).
#[derive(Default)]
pub(crate) struct IndexCache {
    entries: Mutex<HashMap<PathBuf, (Stamp, Arc<IndexFile>)>>,
}

impl IndexCache {
    pub fn read(&self, path: &Path) -> Option<Arc<IndexFile>> {
        let stamp = index_stamp(path)?;
        if let Some((cached, index)) = self.entries.lock().unwrap().get(path)
            && *cached == stamp
        {
            return Some(index.clone());
        }
        let index = Arc::new(read_index(path)?);
        // The stamp must not have moved while parsing (read_index checks the file too).
        if index_stamp(path)? != stamp {
            return None;
        }
        let mut entries = self.entries.lock().unwrap();
        if entries.len() >= 4 {
            entries.clear();
        }
        entries.insert(path.to_path_buf(), (stamp, index.clone()));
        Some(index)
    }
}
