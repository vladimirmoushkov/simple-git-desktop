//! Git's `refresh_index`: before a move of the working files, every index entry is compared with its file.
//!
//! `git switch`, a fast-forward, a merge and `git stash push` begin with it. An entry whose file is found clean, **by the
//! attributes and settings of that moment**, counts as up to date from then on: the write of the index does not look at it
//! again, and if only its stat data were old (a file that was touched or copied back) they are renewed. Without it, files
//! nobody changed show as modified after a move that takes away the rule (`eol=crlf`, `ident`) they were written by.
//!
//! - An entry is looked at with one `lstat` (several threads, as Git's `preload_index`), and its file is read only when the
//!   stat data differ and the size does not tell, or when the entry is racily clean.
//! - Assume-unchanged and skip-worktree entries are taken as they are; an intent-to-add entry, a submodule and an
//!   unmerged path are left as they are. `core.trustctime`, `core.checkstat`, `core.filemode` and `core.symlinks` are
//!   Git's. `core.fsmonitor` is not asked: every file is looked at.
//! - A file that cannot be proved clean is never made so: it is read between two looks that must agree to the
//!   nanosecond, and a file young enough to be changed again within the second its entry names is looked at once more
//!   when the index is written (Git does not do the last one). Where a filter or an encoding would have to run, the
//!   entry keeps its old stat data, and a racily clean one gets size 0, which only makes later reads look at the file.

use super::guards::IndexView;
use super::index_txn::{IndexTxn, file_is_executable, stat_entry, stat_settings};
use super::leading_link::leading_link;
use super::staging::ConversionNames;
use super::worktree_guard::content_id;
use super::worktree_writer::{Stat, parallel_chunked, parallel_with, stat_of};
use crate::Git;
use crate::native_patch::convert::{Crlf, Plan};
use crate::object_id::Format;
use git2::{Error, IndexEntry, ObjectType, Oid, Repository};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;

const LINK: u32 = 0o120000;
const GITLINK: u32 = 0o160000;
const ASSUME_VALID: u16 = 0x8000;
const SKIP_WORKTREE: u16 = 0x4000;
const INTENT_TO_ADD: u16 = 0x2000;

/// What a refresh did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Refreshed {
    /// Entries whose file was looked at (`lstat`).
    pub looked_at: usize,
    /// Files whose content was read.
    pub read: usize,
    /// Entries whose stat data were renewed.
    pub renewed: usize,
}

/// How stat data are compared (`match_stat_data`), and what the platform knows of a file.
struct Rules {
    trust_ctime: bool,
    check_stat: bool,
    filemode: bool,
    symlinks: bool,
    index_seconds: i64,
}

enum Look {
    /// The file is what the entry says.
    Clean,
    /// Only the content can tell. `racy`: the stat data are the entry's.
    Read { stat: Stat, racy: bool },
    /// It is not, or it is not there: the entry stays as it is.
    Changed,
}

impl Rules {
    /// `ie_match_stat` and the part of `ie_modified` that needs no content.
    fn look(&self, entry: &IndexEntry, meta: &std::fs::Metadata) -> Look {
        let kind = if entry.mode & 0o170000 == LINK {
            meta.file_type().is_symlink() || (!self.symlinks && meta.is_file())
        } else {
            meta.is_file() && (!self.filemode || cfg!(windows) || (entry.mode & 0o100 != 0) == file_is_executable(meta))
        };
        if !kind {
            return Look::Changed;
        }
        let now = stat_entry(meta, entry.id);
        let read = |racy| Look::Read { stat: stat_of(meta), racy };
        if entry.file_size == 0 && (now.file_size != 0 || !is_empty_blob(entry.id)) {
            // never filled, or smudged: the size says nothing
            return read(false);
        }
        if now.file_size != entry.file_size {
            return Look::Changed;
        }
        let owner = |e: &IndexEntry| (e.uid, e.gid, e.ino);
        if now.mtime.seconds() != entry.mtime.seconds()
            || (self.check_stat && self.trust_ctime && now.ctime.seconds() != entry.ctime.seconds())
            || (self.check_stat && owner(&now) != owner(entry))
        {
            return read(false);
        }
        if self.index_seconds != 0 && self.index_seconds <= i64::from(entry.mtime.seconds()) {
            return read(true);
        }
        Look::Clean
    }
}

fn is_empty_blob(id: Oid) -> bool {
    Format::of_id(id).hash(ObjectType::Blob, b"").is_ok_and(|empty| empty == id)
}

/// Compares every entry of the transaction's index with its file, as Git does before it moves files. To be called under
/// the index lock, before the first file is written and while the attribute files are still the old ones.
///
/// `replaced` are the paths the move itself writes or removes: the proof has looked at them, and the writer gives them
/// new entries, so they are left out here. After the move, hand the paths it wrote to [`IndexTxn::mark_fresh`]. An error
/// means that nothing was changed.
pub fn refresh_index<'p>(
    txn: &mut IndexTxn,
    git: &Git,
    operation: &str,
    replaced: impl IntoIterator<Item = &'p str>,
) -> Result<Refreshed, Error> {
    let mut done = Refreshed::default();
    let Some(workdir) = txn.repo.workdir().map(Path::to_path_buf) else { return Ok(done) };
    let (trust_ctime, check_stat) = stat_settings(&txn.repo);
    let rules = Rules {
        trust_ctime,
        check_stat,
        filemode: txn.settings.filemode,
        symlinks: txn.settings.symlinks,
        index_seconds: txn.index_seconds().unwrap_or(0),
    };
    let replaced: HashSet<&[u8]> = replaced.into_iter().map(str::as_bytes).collect();
    // the entries the write of the index has to look at itself
    let mut unsure: HashSet<Vec<u8>> = HashSet::new();
    let mut entries: Vec<IndexEntry> = Vec::new();
    for entry in txn.index.iter() {
        if (entry.flags >> 12) & 3 != 0
            || entry.mode & 0o170000 == GITLINK
            || entry.flags & ASSUME_VALID != 0
            || entry.flags_extended & (SKIP_WORKTREE | INTENT_TO_ADD) != 0
        {
            continue;
        }
        if replaced.contains(entry.path.as_slice()) || std::str::from_utf8(&entry.path).is_err() {
            unsure.insert(entry.path);
        } else {
            entries.push(entry);
        }
    }
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(0));

    let never = AtomicBool::new(false);
    let looks = parallel_chunked(
        &entries,
        &never,
        HashMap::<String, bool>::new,
        |beyond_link, entry| {
            let path = name_of(entry);
            if let Some((folder, _)) = path.rsplit_once('/') {
                let known = beyond_link.get(folder).copied();
                let beyond = known.unwrap_or_else(|| {
                    let found = leading_link(&workdir, path).is_some();
                    beyond_link.insert(folder.to_string(), found);
                    found
                });
                if beyond {
                    return Look::Changed;
                }
            }
            match std::fs::symlink_metadata(workdir.join(path)) {
                Ok(meta) => rules.look(entry, &meta),
                Err(_) => Look::Changed,
            }
        },
        &|| {},
        64,
    );
    done.looked_at = entries.len();

    // the content of the ones the stat data say nothing about, through the conversion of `git add`
    let names = std::cell::OnceCell::new();
    let mut to_read: Vec<(IndexEntry, Stat, bool, Plan)> = Vec::new();
    let mut renewed: Vec<IndexEntry> = Vec::new();
    for (entry, look) in entries.into_iter().zip(looks) {
        match look {
            Some(Look::Clean) => {}
            Some(Look::Read { stat, racy }) => {
                let plan = if entry.mode & 0o170000 == LINK {
                    Some(Plan { crlf: Crlf::Binary, ident: false })
                } else {
                    let names = names.get_or_init(|| ConversionNames::new(git, &txn.repo, operation).ok());
                    names.as_ref().and_then(|names| {
                        names.plan(operation, name_of(&entry), &IndexView::new(&txn.repo, &txn.index)).ok()
                    })
                };
                match plan {
                    Some(plan) => to_read.push((entry, stat, racy, plan)),
                    None if racy => renewed.push(smudged(entry)),
                    None => {
                        unsure.insert(entry.path);
                    }
                }
            }
            Some(Look::Changed) | None => {
                unsure.insert(entry.path);
            }
        }
    }
    let mut young: Vec<(Vec<u8>, Oid, Stat)> = Vec::new();
    if !to_read.is_empty() {
        // (a link needs no settings; a file has a plan only when they could be read)
        let converter = match names.get().and_then(Option::as_ref).map(|names| names.converter(operation)) {
            Some(Ok(converter)) => converter,
            _ => crate::native_patch::convert::Converter::from_config(&txn.repo.config()?.snapshot()?)
                .map_err(|why| Error::from_str(&why))?,
        };
        let symlinks = rules.symlinks;
        let answers = parallel_with(
            &to_read,
            &never,
            || Repository::open(&workdir).ok(),
            |repo, (entry, before, _, plan)| {
                let path = name_of(entry);
                let id = repo
                    .as_ref()
                    .map(|repo| content_id(repo, &converter, &workdir, path, &entry.into(), *plan, symlinks));
                let after = std::fs::symlink_metadata(workdir.join(path)).ok()?;
                // (a file that was saved meanwhile is not known)
                (stat_of(&after) == *before).then_some(matches!(id, Some(Ok(id)) if id == entry.id))
            },
        );
        done.read = to_read.len();
        for ((mut entry, stat, racy, _), answer) in to_read.into_iter().zip(answers) {
            match answer.flatten() {
                Some(true) => {
                    if i64::from(stat.mtime.0) >= started {
                        young.push((entry.path.clone(), entry.id, stat));
                    }
                    if !racy {
                        stat.fill(&mut entry);
                        renewed.push(entry);
                        done.renewed += 1;
                    }
                }
                // its stat data are the file's and its content is not: `ce_smudge_racily_clean_entry`
                Some(false) if racy => renewed.push(smudged(entry)),
                Some(false) | None => {
                    unsure.insert(entry.path);
                }
            }
        }
    }
    txn.replace_entries(renewed)?;
    txn.refreshed(unsure, young);
    Ok(done)
}

/// The path of an entry (checked to be text before).
fn name_of(entry: &IndexEntry) -> &str {
    std::str::from_utf8(&entry.path).unwrap_or_default()
}

fn smudged(mut entry: IndexEntry) -> IndexEntry {
    entry.file_size = 0;
    entry
}
