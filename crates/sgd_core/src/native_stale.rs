//! Which tracked files Git would look at again: the ones whose file no longer looks as the index entry says.
//!
//! `git status` compares the stat data stored in an index entry (change and modification time in seconds, size, and
//! on Unix the inode and owner) with the file. A file that looks the same is clean, without being read; a file whose
//! size differs is modified, without being read; any other difference makes Git read the file, convert it as
//! `convert_to_git` does and compare it with the entry's blob. So does a "racy" entry, whose file was written in
//! the second the index was (or later), because the stat data cannot tell then.
//!
//! libgit2 decides the same question with its own reading of the conversion attributes, which differs from Git's in
//! places (quoted patterns, `-text`, `eol` against `autocrlf`, `ident`, filters). The status therefore asks Git's
//! question for every file this module names, and answers it with the shared converter (`native_convert`).

use std::fs::Metadata;
use std::time::SystemTime;

use crate::index::IndexEntry;

/// A tracked file that has to be looked at again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stale {
    /// The path as the index spells it.
    pub path: String,
    /// The size differs from the entry's (and the entry's is not 0): Git calls the file modified without reading it.
    pub resized: bool,
}

/// How the stat data of an entry is compared (`core.trustctime`, `core.checkstat`) and the second of the index file.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StatRules {
    pub trust_ctime: bool,
    /// `core.checkstat=minimal`: only the modification time and the size.
    pub minimal: bool,
    /// The modification time of the index file, in seconds (0: unknown, nothing is racy).
    pub index_time: i64,
}

fn seconds(time: std::io::Result<SystemTime>) -> Option<u32> {
    time.ok()?.duration_since(SystemTime::UNIX_EPOCH).ok().map(|since| since.as_secs() as u32)
}

/// Whether the file `metadata` describes has to be looked at again, against the stat data of its index `entry`.
/// None when the entry is not one Git compares (not a stage-0 regular file, assumed unchanged, outside a sparse
/// checkout, intent to add) or the file is clean.
pub(crate) fn check(rules: &StatRules, entry: &IndexEntry, metadata: &Metadata) -> Option<bool> {
    if !entry.is_regular_file()
        || entry.stage != 0
        || entry.assume_valid
        || entry.skip_worktree
        || entry.intent_to_add
        || !metadata.is_file()
    {
        return None;
    }
    let stat = entry.stat;
    let size = metadata.len() as u32;
    if size != stat.size && stat.size != 0 {
        return Some(true);
    }
    let racy = rules.index_time != 0 && rules.index_time <= i64::from(stat.mtime);
    let mut stale = racy || size != stat.size || seconds(metadata.modified()) != Some(stat.mtime);
    if !stale && rules.trust_ctime && !rules.minimal {
        stale = seconds(change_time(metadata)) != Some(stat.ctime);
    }
    #[cfg(unix)]
    if !stale && !rules.minimal {
        use std::os::unix::fs::MetadataExt;
        stale = metadata.ino() as u32 != stat.ino
            || metadata.uid() != stat.uid
            || metadata.gid() != stat.gid
            || metadata.dev() as u32 != stat.dev;
    }
    stale.then_some(false)
}

/// What Git calls ctime: the inode change time on Unix, the creation time on Windows (Git for Windows stores it so).
fn change_time(metadata: &Metadata) -> std::io::Result<SystemTime> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let seconds = u64::try_from(metadata.ctime()).unwrap_or(0);
        Ok(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
    }
    #[cfg(not(unix))]
    {
        metadata.created()
    }
}
