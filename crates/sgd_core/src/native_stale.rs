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

use git2::{Oid, Repository};
use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use crate::index::{IndexEntry, IndexFile};
use crate::process::{Decline, OrDecline};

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

/// What [`look`] found.
pub(crate) enum Looked {
    /// This tracked file changed: its size is another one, or it is only announced (`git add --intent-to-add`).
    Changed(String),
    Paths {
        /// The paths libgit2 is to be asked about: staged, unmerged, gone, a link, a submodule, another kind or mode.
        ask: Vec<String>,
        /// The files whose content tells, the ones that really look different first.
        stale: Vec<Stale>,
    },
}

/// More paths than this are found faster by libgit2's own walk.
const ASK_AT_MOST: usize = 1000;
/// The entries one thread looks at.
const ENTRIES_PER_THREAD: usize = 500;

/// Looks at the tracked files alone, by the paths of the index, as `git diff` does (`run_diff_files`), and compares the
/// index with HEAD without the working folder. Files that are not tracked cost nothing. None: a full scan answers (a
/// folder of the index is a link or a file now, a name is not text, too much is different).
pub(crate) fn look(
    repo: &Repository,
    directory: &Path,
    index: &IndexFile,
    tip: Option<Oid>,
    rules: &StatRules,
    stop: &dyn Fn() -> bool,
) -> Result<Option<Looked>, Decline> {
    if index.entries.iter().any(|entry| entry.invalid_text) {
        return Ok(None);
    }
    let mut folders: HashSet<&str> = HashSet::new();
    for entry in &index.entries {
        let mut path = entry.path.as_str();
        while let Some((folder, _)) = path.rsplit_once('/') {
            if !folders.insert(folder) {
                break;
            }
            path = folder;
        }
    }
    // Git does not read through a link in the place of a folder (on Windows it does through a junction)
    let another_kind = |folder: &&str| {
        std::fs::symlink_metadata(directory.join(folder)).is_ok_and(|metadata| !metadata.file_type().is_dir())
    };
    if folders.iter().any(another_kind) {
        return Ok(None);
    }
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 8));
    let share = index.entries.len().div_ceil(threads).max(ENTRIES_PER_THREAD);
    let parts: Vec<Part> = std::thread::scope(|scope| {
        let mut shares = index.entries.chunks(share);
        let own = shares.next().unwrap_or_default();
        let others: Vec<_> = shares.map(|entries| scope.spawn(|| look_at(directory, entries, rules))).collect();
        let mut parts = vec![look_at(directory, own, rules)];
        parts.extend(
            others.into_iter().map(|part| part.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))),
        );
        parts
    });
    if stop() {
        return Err(Decline::new(crate::scan_gate::SUPERSEDED));
    }
    let (mut ask, mut different, mut racy) = (BTreeSet::new(), Vec::new(), Vec::new());
    for part in parts {
        if let Some(path) = part.changed {
            return Ok(Some(Looked::Changed(path)));
        }
        ask.extend(part.ask);
        different.extend(part.different);
        racy.extend(part.racy);
    }
    // (libgit2 may keep the index it read before)
    let mut staged = repo.index().or_decline("the index cannot be read")?;
    staged.read(false).or_decline("the index cannot be read")?;
    let head = match tip {
        Some(tip) => Some(repo.find_commit(tip).and_then(|c| c.tree()).or_decline("HEAD's tree cannot be read")?),
        None => None,
    };
    let diff = repo
        .diff_tree_to_index(head.as_ref(), Some(&staged), None)
        .or_decline("the index could not be compared with HEAD")?;
    for delta in diff.deltas() {
        for file in [delta.old_file(), delta.new_file()] {
            match file.path_bytes().map(std::str::from_utf8) {
                Some(Ok(path)) => drop(ask.insert(path.to_string())),
                Some(Err(_)) => return Ok(None),
                None => {}
            }
        }
        if ask.len() > ASK_AT_MOST {
            break;
        }
    }
    if ask.len() > ASK_AT_MOST {
        return Ok(None);
    }
    different.append(&mut racy);
    Ok(Some(Looked::Paths { ask: ask.into_iter().collect(), stale: different }))
}

#[derive(Default)]
struct Part {
    /// The first file that changed for certain: more is not looked for.
    changed: Option<String>,
    ask: Vec<String>,
    different: Vec<Stale>,
    /// Looks the same, but was written in the second of the index.
    racy: Vec<Stale>,
}

fn look_at(directory: &Path, entries: &[IndexEntry], rules: &StatRules) -> Part {
    let mut part = Part::default();
    let unhurried = StatRules { index_time: 0, ..*rules };
    for entry in entries {
        if entry.stage == 0 && entry.assume_valid {
            continue; // Git does not look at the file
        }
        let found = std::fs::symlink_metadata(directory.join(&entry.path));
        if entry.stage == 0 && entry.skip_worktree && found.is_err() {
            continue; // outside of a sparse checkout, and not there
        }
        if entry.stage == 0 && entry.intent_to_add {
            part.changed = Some(entry.path.clone());
            return part;
        }
        let plain = entry.stage == 0 && entry.is_regular_file() && !entry.skip_worktree;
        let Some(metadata) = found.ok().filter(|found| plain && found.is_file() && same_mode(entry, found)) else {
            part.ask.push(entry.path.clone());
            continue;
        };
        let stale = |resized| Stale { path: entry.path.clone(), resized };
        match check(rules, entry, &metadata) {
            None => {}
            Some(true) => {
                part.changed = Some(entry.path.clone());
                return part;
            }
            Some(false) if check(&unhurried, entry, &metadata).is_some() => part.different.push(stale(false)),
            Some(false) => part.racy.push(stale(false)),
        }
    }
    part
}

#[cfg(unix)]
fn same_mode(entry: &IndexEntry, metadata: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    (entry.mode & 0o100 != 0) == (metadata.permissions().mode() & 0o100 != 0)
}

#[cfg(not(unix))]
fn same_mode(_: &IndexEntry, _: &Metadata) -> bool {
    true
}
