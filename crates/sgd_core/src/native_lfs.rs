//! Git LFS files in the status, compared in-process.
//!
//! Git runs a file whose `filter=lfs` through the clean filter before it compares it with the index, and the index holds
//! a pointer (`version`, `oid sha256:<hex>`, `size <bytes>`). So a working file is unchanged when its SHA-256 and its size
//! are the pointer's. The question is always whether the clean filter would give the indexed blob again
//! (`lfs::pointer::clean`), so a pointer's own text in the working folder is that text, an empty file is an empty blob,
//! and any indexed blob that git-lfs would not write is modified. The caller decides that the path is an LFS file
//! (`Conversion::Lfs`: `filter=lfs`, no other program named for it and no `lfs.extension.*`).
//!
//! The size is compared first, then a streamed, cancellable SHA-256, cached by the file's path, size, modification time
//! and change time (a write moves the change time, which no program can set back, where a same-size edit with the
//! modification time restored kept the old digest). A pointer's text that stands in place of the content is modified
//! for Git by the size in the index entry, before any filter: the caller asks that first (`native_stale`).
//! Staging stays refused: it has to store the content first.

use crate::lfs::pointer;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::Mutex;
use std::time::SystemTime;

/// What the comparison found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The working file is the pointer's content: Git's status shows no change.
    Unchanged,
    /// Git's clean filter would give another blob than the indexed one.
    Modified,
}

/// Most files whose digests are remembered.
const CACHE_ENTRIES: usize = 4096;

/// The time the file's metadata last changed (a write moves it, and no program can set it back): nanoseconds since
/// the system's epoch. None where it cannot be read, and then nothing is cached.
#[cfg(unix)]
pub(crate) fn change_stamp(_file: &Path, metadata: &std::fs::Metadata) -> Option<i128> {
    use std::os::unix::fs::MetadataExt;
    Some(i128::from(metadata.ctime()) * 1_000_000_000 + i128::from(metadata.ctime_nsec()))
}

#[cfg(windows)]
pub(crate) fn change_stamp(file: &Path, _metadata: &std::fs::Metadata) -> Option<i128> {
    change_stamp_of(&std::fs::File::open(file).ok()?)
}

/// The same for a file that is open already.
#[cfg(windows)]
pub(crate) fn change_stamp_of(handle: &std::fs::File) -> Option<i128> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx};
    // SAFETY: `info` is a plain struct of integers, and the call writes at most its size.
    let mut info: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    let size = u32::try_from(std::mem::size_of::<FILE_BASIC_INFO>()).ok()?;
    let read = unsafe {
        GetFileInformationByHandleEx(handle.as_raw_handle().cast(), FileBasicInfo, (&raw mut info).cast(), size)
    };
    (read != 0).then_some(i128::from(info.ChangeTime))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn change_stamp(_file: &Path, _metadata: &std::fs::Metadata) -> Option<i128> {
    None
}

/// How much older than the moment of hashing the file's times must be for the digest to be remembered (Git's racy rule:
/// a file written in the same clock tick as the stamp can be written again without the stamp moving; NTFS takes its times
/// from a tick of about 15.6 ms, other file systems keep 1 or 2 s). 2 s is safe on every file system.
pub(crate) const RACY_MARGIN: std::time::Duration = std::time::Duration::from_secs(2);

/// Whether a change stamp (see `change_stamp`) is older than `started` by the margin.
pub(crate) fn change_is_settled(changed: i128, started: SystemTime) -> bool {
    let Ok(since_epoch) = started.duration_since(SystemTime::UNIX_EPOCH) else { return false };
    let limit = i128::try_from(since_epoch.saturating_sub(RACY_MARGIN).as_nanos()).unwrap_or(0);
    #[cfg(windows)]
    {
        // 100 ns ticks since 1601-01-01
        changed <= limit / 100 + 116_444_736_000_000_000
    }
    #[cfg(not(windows))]
    {
        changed <= limit
    }
}

/// What a digest was computed from.
pub(crate) type Stamp = (u64, SystemTime, i128);

pub(crate) fn stamp_of(file: &Path, metadata: &std::fs::Metadata) -> Option<Stamp> {
    Some((metadata.len(), metadata.modified().ok()?, change_stamp(file, metadata)?))
}

/// Whether the stamp vouches for what was read from `started` on: a file may be written again within the clock tick of
/// its times (Git's racy rule).
pub(crate) fn is_settled(stamp: Stamp, started: SystemTime) -> bool {
    stamp.1.checked_add(RACY_MARGIN).is_some_and(|settled| settled <= started) && change_is_settled(stamp.2, started)
}

/// Digests of working files already computed, by path, size, modification time and change time. Bounded.
#[derive(Default)]
pub(crate) struct LfsCache {
    digests: Mutex<HashMap<String, (Stamp, String)>>,
}

impl std::fmt::Debug for LfsCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LfsCache")
    }
}

impl LfsCache {
    fn get(&self, path: &str, stamp: Stamp) -> Option<String> {
        let digests = self.digests.lock().unwrap();
        digests.get(path).filter(|(known, _)| *known == stamp).map(|(_, digest)| digest.clone())
    }

    fn put(&self, path: &str, stamp: Stamp, digest: String) {
        let mut digests = self.digests.lock().unwrap();
        if digests.len() >= CACHE_ENTRIES && !digests.contains_key(path) {
            // A bounded table: when it is full the oldest knowledge is as good as none, so start again.
            digests.clear();
        }
        digests.insert(path.to_string(), (stamp, digest));
    }

    /// Entries held (tests).
    #[cfg(test)]
    fn len(&self) -> usize {
        self.digests.lock().unwrap().len()
    }

    /// Whether the working `file` is what the indexed LFS `blob` stands for: whether the clean filter would give that
    /// blob again. `stop` ends the hashing early (the answer is then None); `key` names the file in the cache.
    pub(crate) fn compare(&self, key: &str, file: &Path, blob: &[u8], stop: &dyn Fn() -> bool) -> Option<Verdict> {
        let verdict = |same: bool| Some(if same { Verdict::Unchanged } else { Verdict::Modified });
        let size = std::fs::metadata(file).ok()?.len();
        if size < pointer::LIMIT as u64 {
            return verdict(pointer::clean(std::fs::read(file).ok()?) == blob);
        }
        let Some(pointer) = pointer::decode(blob) else { return verdict(false) };
        // (git-lfs writes one form only: an indexed pointer in any other is not what it would write)
        if size != pointer.size || pointer::text(&pointer.oid, pointer.size).as_bytes() != blob {
            return verdict(false);
        }
        verdict(self.digest(key, file, stop)?.0 == pointer.oid)
    }

    /// The SHA-256 and the size of `file`, from the cache where its stamps vouch for it. To show and to compare; never
    /// the proof that a content is safe to replace. None when `stop` turned true or the file could not be read.
    pub(crate) fn digest(&self, key: &str, file: &Path, stop: &dyn Fn() -> bool) -> Option<(String, u64)> {
        let metadata = std::fs::metadata(file).ok()?;
        let size = metadata.len();
        let stamp = stamp_of(file, &metadata);
        if let Some(digest) = stamp.and_then(|stamp| self.get(key, stamp)) {
            return Some((digest, size));
        }
        let started = SystemTime::now();
        let digest = sha256(file, stop)?;
        // The file may have been written while it was read, or again within the same clock tick as its stamps
        // (Git's racy rule): remember only what the stamps vouch for, that is, times older than the hashing
        // by the margin.
        if let Some(stamp) = stamp
            && is_settled(stamp, started)
            && std::fs::metadata(file).ok().and_then(|after| stamp_of(file, &after)) == Some(stamp)
        {
            self.put(key, stamp, digest.clone());
        }
        Some((digest, size))
    }
}

/// The name of a working file in the cache.
pub(crate) fn key(directory: &Path, path: &str) -> String {
    format!("{}|{path}", directory.display())
}

/// The SHA-256 of a file, read in chunks; None when `stop` turns true or the file cannot be read.
pub(crate) fn sha256(file: &Path, stop: &dyn Fn() -> bool) -> Option<String> {
    let mut reader = std::fs::File::open(file).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        if stop() {
            return None;
        }
        let read = reader.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Some(pointer::hex(&hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pointer_text(content: &[u8]) -> String {
        pointer::text(&pointer::hex(&Sha256::digest(content)), content.len() as u64)
    }

    fn folder(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("simplegit-lfs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn a_file_is_compared_with_its_pointer_by_size_then_digest_and_the_digest_is_cached() {
        let dir = folder("compare");
        let content = b"the big file content".repeat(1000);
        let pointer = pointer_text(&content);
        let file = dir.join("big.bin");
        std::fs::write(&file, &content).unwrap();
        std::thread::sleep(RACY_MARGIN + std::time::Duration::from_millis(200)); // the stamps must be settled to be cached
        let cache = LfsCache::default();
        let never = || false;
        assert_eq!(cache.compare("big.bin", &file, pointer.as_bytes(), &never), Some(Verdict::Unchanged));
        assert_eq!(cache.len(), 1);
        // The same size and another content: modified.
        let mut other = content.clone();
        other[10] ^= 1;
        std::fs::write(&file, &other).unwrap();
        assert_eq!(cache.compare("big.bin", &file, pointer.as_bytes(), &never), Some(Verdict::Modified));
        // Another size is decided without hashing.
        std::fs::write(&file, b"short").unwrap();
        assert_eq!(cache.compare("big.bin", &file, pointer.as_bytes(), &never), Some(Verdict::Modified));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_files_pointer_text_and_a_blob_that_is_not_a_pointer() {
        let dir = folder("edges");
        let content = b"data data data".to_vec();
        let pointer = pointer_text(&content);
        let cache = LfsCache::default();
        let never = || false;
        let file = dir.join("f");
        std::fs::write(&file, b"").unwrap();
        assert_eq!(cache.compare("f", &file, pointer.as_bytes(), &never), Some(Verdict::Modified));
        // The clean filter passes the pointer's own text through (in place of the content the size told Git before).
        std::fs::write(&file, pointer.as_bytes()).unwrap();
        assert_eq!(cache.compare("f", &file, pointer.as_bytes(), &never), Some(Verdict::Unchanged));
        std::fs::write(&file, pointer_text(b"other").as_bytes()).unwrap();
        assert_eq!(cache.compare("f", &file, pointer.as_bytes(), &never), Some(Verdict::Modified));
        // An indexed blob that is not a canonical pointer: the clean filter would write one, so it is modified.
        std::fs::write(&file, &content).unwrap();
        assert_eq!(cache.compare("f", &file, b"not a pointer\n", &never), Some(Verdict::Modified));
        // Stopped while hashing: no answer.
        let big = b"x".repeat(2000);
        std::fs::write(&file, &big).unwrap();
        assert_eq!(cache.compare("f", &file, pointer_text(&big).as_bytes(), &|| true), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// G2 recheck N6: a same-size edit with the modification time put back must not be answered from the cache.
    #[test]
    fn an_edit_that_keeps_the_size_and_restores_the_modification_time_is_seen() {
        let dir = folder("restored-time");
        let content = b"the same size, edited in place".repeat(200);
        let pointer = pointer_text(&content);
        let file = dir.join("f.bin");
        std::fs::write(&file, &content).unwrap();
        std::thread::sleep(RACY_MARGIN + std::time::Duration::from_millis(200)); // the stamps must be settled to be cached
        let cache = LfsCache::default();
        let never = || false;
        assert_eq!(cache.compare("f.bin", &file, pointer.as_bytes(), &never), Some(Verdict::Unchanged));
        assert_eq!(cache.len(), 1);
        let modified = std::fs::metadata(&file).unwrap().modified().unwrap();
        let mut edited = content.clone();
        edited[100] ^= 1;
        std::fs::write(&file, &edited).unwrap();
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(modified).unwrap();
        assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), modified, "the time is back");
        assert_eq!(cache.compare("f.bin", &file, pointer.as_bytes(), &never), Some(Verdict::Modified));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A rewrite of the same size within the clock tick of the first read (no wait at all) is seen: nothing is cached from a
    /// file whose times are not older than the hashing by the margin (Git's racy rule).
    #[test]
    fn a_rewrite_in_the_same_tick_is_seen_and_nothing_racy_is_cached() {
        let dir = folder("same-tick");
        let content = b"the same size, rewritten at once".repeat(100);
        let pointer = pointer_text(&content);
        let file = dir.join("f.bin");
        let cache = LfsCache::default();
        let never = || false;
        for round in 0..20 {
            let mut now = content.clone();
            if round % 2 == 1 {
                now[7] ^= 1;
            }
            std::fs::write(&file, &now).unwrap();
            let expected = if round % 2 == 1 { Verdict::Modified } else { Verdict::Unchanged };
            assert_eq!(cache.compare("f.bin", &file, pointer.as_bytes(), &never), Some(expected), "round {round}");
        }
        assert_eq!(cache.len(), 0, "a file this fresh is not remembered");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_cache_is_bounded() {
        let cache = LfsCache::default();
        let now = SystemTime::now();
        for i in 0..CACHE_ENTRIES + 10 {
            cache.put(&format!("f{i}"), (1, now, 0), "d".into());
        }
        assert!(cache.len() <= CACHE_ENTRIES);
    }
}
