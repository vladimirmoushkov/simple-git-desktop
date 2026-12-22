//! Git LFS files in the status, compared in-process.
//!
//! Git runs a file whose `filter=lfs` through the clean filter before it compares it with the index, and the index holds
//! a pointer (`version`, `oid sha256:<hex>`, `size <bytes>`). So a working file is unchanged when its SHA-256 and its size
//! are the pointer's. That is safe for the status only, and only under these conditions (G2 review, answer 2): the path
//! matches `filter=lfs` and that filter is configured and there is no `lfs.extension.*` (the caller decides this,
//! `Conversion::Lfs`); the indexed blob is a canonical pointer (anything else is a file the clean filter would turn into
//! a pointer, so it is modified); the size is compared first, then a streamed, cancellable SHA-256, cached by the file's
//! path, size, modification time and change time (a write moves the change time, which no program can set back, where
//! a same-size edit with the modification time restored kept the old digest); an empty file against a pointer is modified (the clean filter passes it through as
//! an empty blob); a file that holds the indexed pointer's own text is unchanged, because the filter passes a pointer
//! through (measured against git-lfs 3.0.2: a pointer committed as such). Where that text stands in place of the content
//! Git says modified from the size in the index entry, before any filter: the caller asks that first (`native_stale`).
//! Another pointer's text is modified; an empty file against the empty blob is unchanged. Staging and the diffs of an unstaged LFS file stay refused: they need the clean filter's output.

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

/// A parsed canonical pointer.
#[derive(Debug, PartialEq, Eq)]
struct Pointer {
    oid: String,
    size: u64,
}

const VERSION: &str = "version https://git-lfs.github.com/spec/v1";
/// A pointer is a few lines (about 130 bytes); a blob or file above this is not one.
const POINTER_LIMIT: u64 = 1024;
/// Most files whose digests are remembered.
const CACHE_ENTRIES: usize = 4096;

/// The canonical pointer `bytes` hold, or None (not text, other keys, another order, a changed spelling: Git LFS writes
/// one form only, and an indexed blob in any other form is not what the clean filter would write).
fn canonical_pointer(bytes: &[u8]) -> Option<Pointer> {
    if bytes.len() as u64 > POINTER_LIMIT {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines = text.split('\n');
    if lines.next()? != VERSION {
        return None;
    }
    let oid = lines.next()?.strip_prefix("oid sha256:")?;
    let size = lines.next()?.strip_prefix("size ")?;
    // id-lint: an LFS digest
    if oid.len() != 64 || !oid.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return None;
    }
    let parsed: u64 = size.parse().ok()?;
    let pointer = Pointer { oid: oid.to_string(), size: parsed };
    (format!("{VERSION}\noid sha256:{}\nsize {}\n", pointer.oid, pointer.size) == text).then_some(pointer)
}

/// The time the file's metadata last changed (a write moves it, and no program can set it back): nanoseconds since
/// the system's epoch. None where it cannot be read, and then nothing is cached.
#[cfg(unix)]
fn change_stamp(_file: &Path, metadata: &std::fs::Metadata) -> Option<i128> {
    use std::os::unix::fs::MetadataExt;
    Some(i128::from(metadata.ctime()) * 1_000_000_000 + i128::from(metadata.ctime_nsec()))
}

#[cfg(windows)]
fn change_stamp(file: &Path, _metadata: &std::fs::Metadata) -> Option<i128> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx};
    let handle = std::fs::File::open(file).ok()?;
    // SAFETY: `info` is a plain struct of integers, and the call writes at most its size.
    let mut info: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    let size = u32::try_from(std::mem::size_of::<FILE_BASIC_INFO>()).ok()?;
    let read = unsafe {
        GetFileInformationByHandleEx(handle.as_raw_handle().cast(), FileBasicInfo, (&raw mut info).cast(), size)
    };
    (read != 0).then_some(i128::from(info.ChangeTime))
}

#[cfg(not(any(unix, windows)))]
fn change_stamp(_file: &Path, _metadata: &std::fs::Metadata) -> Option<i128> {
    None
}

/// How much older than the moment of hashing the file's times must be for the digest to be remembered (Git's racy rule:
/// a file written in the same clock tick as the stamp can be written again without the stamp moving; NTFS takes its times
/// from a tick of about 15.6 ms, other file systems keep 1 or 2 s). 2 s is safe on every file system.
const RACY_MARGIN: std::time::Duration = std::time::Duration::from_secs(2);

/// Whether a change stamp (see `change_stamp`) is older than `started` by the margin.
fn change_is_settled(changed: i128, started: SystemTime) -> bool {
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

/// What a cached digest was computed from.
type Stamp = (u64, SystemTime, i128);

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

    /// Whether the working `file` is what the indexed LFS `blob` stands for. `stop` ends the hashing early (the answer
    /// is then None); `key` names the file in the cache.
    pub(crate) fn compare(&self, key: &str, file: &Path, blob: &[u8], stop: &dyn Fn() -> bool) -> Option<Verdict> {
        let metadata = std::fs::metadata(file).ok()?;
        let size = metadata.len();
        if blob.is_empty() {
            // The clean filter passes an empty file through as the empty blob.
            return Some(if size == 0 { Verdict::Unchanged } else { Verdict::Modified });
        }
        let Some(pointer) = canonical_pointer(blob) else { return Some(Verdict::Modified) };
        if size == 0 {
            // `git lfs clean` passes an empty file through as an empty blob, never as a pointer.
            return Some(Verdict::Modified);
        }
        if size == blob.len() as u64 && std::fs::read(file).ok()? == blob {
            return Some(Verdict::Unchanged);
        }
        if size != pointer.size {
            return Some(Verdict::Modified);
        }
        let modified = metadata.modified().ok()?;
        let stamp = change_stamp(file, &metadata).map(|changed| (size, modified, changed));
        let digest = match stamp.and_then(|stamp| self.get(key, stamp)) {
            Some(digest) => digest,
            None => {
                let started = SystemTime::now();
                let digest = sha256(file, stop)?;
                // The file may have been written while it was read, or again within the same clock tick as its stamps
                // (Git's racy rule): remember only what the stamps vouch for, that is, times older than the hashing
                // by the margin.
                if let Some(stamp) = stamp
                    && modified.checked_add(RACY_MARGIN).is_some_and(|settled| settled <= started)
                    && change_is_settled(stamp.2, started)
                    && std::fs::metadata(file).ok().is_some_and(|after| {
                        after.len() == size
                            && after.modified().ok() == Some(modified)
                            && change_stamp(file, &after) == Some(stamp.2)
                    })
                {
                    self.put(key, stamp, digest.clone());
                }
                digest
            }
        };
        Some(if digest == pointer.oid { Verdict::Unchanged } else { Verdict::Modified })
    }
}

/// The SHA-256 of a file, read in chunks; None when `stop` turns true or the file cannot be read.
fn sha256(file: &Path, stop: &dyn Fn() -> bool) -> Option<String> {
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
    let digest = hasher.finalize();
    Some(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pointer_text(content: &[u8]) -> String {
        let digest: String = Sha256::digest(content).iter().map(|b| format!("{b:02x}")).collect();
        format!("{VERSION}\noid sha256:{digest}\nsize {}\n", content.len())
    }

    fn folder(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("simplegit-lfs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn only_the_canonical_form_is_a_pointer() {
        let good = pointer_text(b"hello lfs");
        assert!(canonical_pointer(good.as_bytes()).is_some());
        assert!(canonical_pointer(good.replace("size 9", "size 09").as_bytes()).is_none());
        assert!(canonical_pointer(good.trim_end().as_bytes()).is_none(), "the last newline is part of it");
        assert!(canonical_pointer(good.to_uppercase().as_bytes()).is_none());
        assert!(canonical_pointer(b"plain text\n").is_none());
        assert!(canonical_pointer(format!("{good}ext-0-foo sha256:00\n").as_bytes()).is_none(), "extra keys");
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
