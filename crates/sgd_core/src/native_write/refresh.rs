//! The index refresh before a move of the working files: the index entries are compared with their files.
//!
//! A switch, a fast-forward, a merge and a stash push begin with it. An entry whose file is found clean, **by the
//! attributes and settings of that moment**, counts as up to date from then on: the write of the index does not compare
//! it by content again, and if only its stat data were old (a file that was touched or copied back) they are renewed.
//! Without this, files nobody changed show as modified after a move that takes away the rule (`eol=crlf`, `ident`) they
//! were written by. `git switch`, `git pull` and `git stash push` leave them clean too (tests/native_refresh.rs:
//! `a_switch_refreshes_the_index_as_git_does`, `a_pull_refreshes_the_index_as_git_does`,
//! `a_stash_that_takes_a_rule_away_leaves_the_files_clean_as_git_does`).
//!
//! - An entry is looked at with one `lstat` (several threads share them), and its file is read only when the stat data
//!   differ and the size does not tell, or when the entry is racily clean. On Windows, where each `lstat` opens the file, the
//!   listing of its folder is asked first ([`clean_in_listing`]).
//! - Assume-unchanged, skip-worktree and intent-to-add entries, submodules and unmerged paths are left as they are.
//!   `core.trustctime`, `core.checkstat`, `core.filemode` and `core.symlinks` are honoured. `core.fsmonitor` is not
//!   asked: every file is looked at.
//! - A file that cannot be proved clean is never made so: it is read between two looks that must agree to the
//!   nanosecond, and a file young enough to be changed again within the second its entry names is looked at once more
//!   when the index is written. Where a filter or an encoding would have to run, the entry keeps its old stat data, and
//!   a racily clean one gets size 0, which only makes later reads look at the file.

use super::guards::IndexView;
use super::index_txn::{IndexTxn, LookAgain, file_is_executable, stat_entry};
use super::leading_link::leading_link;
use super::many_looks::look_at_many;
use super::marks::mark;
use super::staging::ConversionNames;
use super::worktree_guard::content_id;
use super::worktree_writer::{Stat, copy_of, parallel_lent, stat_of};
use crate::Git;
use crate::native_patch::convert::Plan;
use crate::object_id::Format;
use git2::{Error, IndexEntry, ObjectType, Oid};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

const LINK: u32 = 0o120000;
const GITLINK: u32 = 0o160000;
const ASSUME_VALID: u16 = 0x8000;
const SKIP_WORKTREE: u16 = 0x4000;
const INTENT_TO_ADD: u16 = 0x2000;

/// From so many files on, a look at them has a helper from the start ([`look_at_many`]).
///
/// Measured by turns with Git on a quiet machine with 8 processors: a look at 1,000 files takes 0.7 ms instead of 2.7, at 2,000
/// 1.2 instead of 5.4, at 10,000 5.3 instead of 8.1, at 100,000 57 instead of 81. A switch at 200 files takes as long as before.
const MANY_LOOKS: usize = 200;

/// A folder is listed for the sake of its tracked files as long as it does not have many more names than they are: so many
/// names for each of them, and some more. The files that the listing did not come to are looked at by their names.
const NAMES_FOR_A_FILE: usize = 8;
const NAMES_MORE: usize = 16;

/// What a refresh did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Refreshed {
    /// Entries whose file was looked at.
    pub looked_at: usize,
    /// Those of them that were looked at by their names (`lstat`). The others are clean by the listing of their folder.
    pub by_name: usize,
    /// Files whose content was read.
    pub read: usize,
    /// Entries whose stat data were renewed.
    pub renewed: usize,
}

/// What deciding by stat data needs: the settings that say which of them count, and the time of the index that was
/// read.
#[derive(Clone, Copy)]
struct Rules {
    trust_ctime: bool,
    check_stat: bool,
    filemode: bool,
    symlinks: bool,
    index_seconds: i64,
}

#[derive(PartialEq, Eq, Debug)]
enum Look {
    /// The file is what the entry says.
    Clean,
    /// Only the content can tell. `racy`: the stat data are the entry's.
    Read { stat: Stat, racy: bool },
    /// It is not, or it is not there: the entry stays as it is.
    Changed,
}

impl Rules {
    /// Whether the file is the entry's or not, as far as that can be said without reading it, or that it has to be
    /// read.
    fn look(&self, entry: &Known, meta: &std::fs::Metadata) -> Look {
        let kind = if entry.mode & 0o170000 == LINK {
            meta.file_type().is_symlink() || (!self.symlinks && meta.is_file())
        } else {
            meta.is_file() && (!self.filemode || cfg!(windows) || (entry.mode & 0o100 != 0) == file_is_executable(meta))
        };
        if !kind {
            return Look::Changed;
        }
        // (of the file only what the system says of it is compared: it has no id, and this one is never looked at)
        let now = stat_entry(meta, Format::Sha1.zero());
        let read = |racy| Look::Read { stat: stat_of(meta), racy };
        if entry.size == 0 && (now.file_size != 0 || !entry.is_empty) {
            // never filled, or smudged: the size says nothing
            return read(false);
        }
        if now.file_size != entry.size {
            return Look::Changed;
        }
        if now.mtime.seconds() != entry.modified
            || (self.check_stat && self.trust_ctime && now.ctime.seconds() != entry.changed)
            || (self.check_stat && (now.uid, now.gid, now.ino) != (entry.uid, entry.gid, entry.ino))
        {
            return read(false);
        }
        if self.index_seconds != 0 && self.index_seconds <= i64::from(entry.modified) {
            return read(true);
        }
        Look::Clean
    }
}

/// What an entry says of its file, as far as a look compares it.
#[derive(Clone, Copy)]
struct Known {
    mode: u32,
    size: u32,
    /// In seconds, as is `changed`.
    modified: i32,
    changed: i32,
    uid: u32,
    gid: u32,
    ino: u32,
    /// Of size 0 because its content is empty, not because the size says nothing.
    is_empty: bool,
}

impl Known {
    fn of(entry: &IndexEntry) -> Known {
        Known {
            mode: entry.mode,
            size: entry.file_size,
            modified: entry.mtime.seconds(),
            changed: entry.ctime.seconds(),
            uid: entry.uid,
            gid: entry.gid,
            ino: entry.ino,
            is_empty: entry.file_size == 0 && is_empty_blob(entry.id),
        }
    }
}

fn is_empty_blob(id: Oid) -> bool {
    Format::of_id(id).hash(ObjectType::Blob, b"").is_ok_and(|empty| empty == id)
}

fn rules_of(txn: &IndexTxn) -> Rules {
    Rules {
        trust_ctime: txn.settings.trust_ctime,
        check_stat: txn.settings.check_stat,
        filemode: txn.settings.filemode,
        symlinks: txn.settings.symlinks,
        index_seconds: txn.index_seconds().unwrap_or(0),
    }
}

/// Whether the stat data alone show that the file is the entry's. A racily clean one counts as not, so that staging
/// reads it again instead of passing over an edit.
pub(super) fn is_settled(txn: &IndexTxn, entry: &IndexEntry, meta: &std::fs::Metadata) -> bool {
    matches!(rules_of(txn).look(&Known::of(entry), meta), Look::Clean)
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
    let replaced: HashSet<&[u8]> = replaced.into_iter().map(str::as_bytes).collect();
    let chosen = look_through(txn, true, &replaced)?.chosen;
    mark("entries gone through");
    refresh_chosen(txn, git, operation, chosen)
}

/// The entries that a refresh compares with their files, and the names of those that it leaves to the write of the index.
#[derive(Default)]
pub(super) struct Chosen {
    entries: ToCompare,
    unsure: HashSet<Vec<u8>>,
}

/// The entries to compare with their files. Nearly all are clean, and nobody needs a copy of those. So here is only what
/// the look asks for, one behind the other in memory that several threads can own together.
#[derive(Default)]
struct ToCompare {
    entries: Vec<Place>,
    paths: String,
    /// The entries in the same order, where the caller had copies already. Else they are where the index has them.
    copies: Vec<IndexEntry>,
}

struct Place {
    known: Known,
    path: Range<usize>,
    /// Its number in the index.
    number: usize,
}

impl ToCompare {
    fn add(&mut self, known: Known, path: &str, number: usize) {
        let begin = self.paths.len();
        self.paths.push_str(path);
        self.entries.push(Place { known, path: begin..self.paths.len(), number });
    }
}

/// What one pass over the entries of an index says.
#[derive(Default)]
pub(super) struct LookedThrough {
    pub(super) has_conflicts: bool,
    pub(super) has_intent_to_add: bool,
    /// For [`refresh_chosen`]; empty when it was not asked for.
    pub(super) chosen: Chosen,
}

/// Goes over the entries once, for all that a write asks of them before it begins. `choose`: what to compare as well.
pub(super) fn look_through(txn: &IndexTxn, choose: bool, replaced: &HashSet<&[u8]>) -> Result<LookedThrough, Error> {
    let mut found = LookedThrough::default();
    if choose {
        found.chosen.entries.entries.reserve(txn.index.len());
    }
    for (number, entry) in txn.index.views()?.iter().enumerate() {
        let (flags, extended) = (entry.flags(), entry.flags_extended());
        found.has_conflicts |= (flags >> 12) & 3 != 0;
        found.has_intent_to_add |= extended & INTENT_TO_ADD != 0;
        if !choose || !is_compared(flags, extended, entry.mode()) {
            continue;
        }
        match std::str::from_utf8(entry.path()) {
            Ok(path) if !replaced.contains(entry.path()) => {
                found.chosen.entries.add(Known::of(&entry.to_entry_without_path()), path, number);
            }
            _ => {
                found.chosen.unsure.insert(entry.path().to_vec());
            }
        }
    }
    Ok(found)
}

/// [`refresh_index`] for the entries that [`look_through`] chose, with no edit of the index in between.
pub(super) fn refresh_chosen(
    txn: &mut IndexTxn,
    git: &Git,
    operation: &str,
    chosen: Chosen,
) -> Result<Refreshed, Error> {
    let Chosen { entries, mut unsure } = chosen;
    let (done, more) = compare(txn, git, operation, entries)?;
    unsure.extend(more);
    txn.refreshed(LookAgain::Only(unsure));
    Ok(done)
}

/// [`refresh_index`] for the entries of these names alone, each as the index spells it: they are looked up, and no other entry is
/// gone through. The write of the index looks at the others itself.
pub(super) fn refresh_named(
    txn: &mut IndexTxn,
    git: &Git,
    operation: &str,
    names: &HashSet<Vec<u8>>,
) -> Result<Refreshed, Error> {
    let mut entries: Vec<IndexEntry> = Vec::new();
    for name in names {
        let Ok(path) = std::str::from_utf8(name) else { continue };
        // (with `core.ignoreCase` the answer can be an entry in other capitals, which was not asked about)
        if let Some(entry) = txn.index.get_path(Path::new(path), 0)
            && entry.path == *name
            && is_compared(entry.flags, entry.flags_extended, entry.mode)
        {
            entries.push(entry);
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let mut settled: HashSet<Vec<u8>> = entries.iter().map(|entry| entry.path.clone()).collect();
    let mut to_compare = ToCompare::default();
    for (number, entry) in entries.iter().enumerate() {
        to_compare.add(Known::of(entry), name_of(entry), number);
    }
    to_compare.copies = entries;
    let (done, unsure) = compare(txn, git, operation, to_compare)?;
    settled.retain(|path| !unsure.contains(path));
    txn.refreshed(LookAgain::AllBut(settled));
    Ok(done)
}

/// Whether a refresh compares such an entry with its file.
fn is_compared(flags: u16, flags_extended: u16, mode: u32) -> bool {
    (flags >> 12) & 3 == 0
        && mode & 0o170000 != GITLINK
        && flags & ASSUME_VALID == 0
        && flags_extended & (SKIP_WORKTREE | INTENT_TO_ADD) == 0
}

thread_local! {
    static BY_FOLDERS: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// For a test: the refreshes of this thread ask the listings of the folders first (or never). `None` gives back the rule: on
/// Windows they do.
#[doc(hidden)]
pub fn set_by_folders(on: Option<bool>) {
    BY_FOLDERS.with(|cell| cell.set(on));
}

/// What a look said, and whether the file was asked by its name.
type Looked = (Look, bool);

fn look_by_name(workdir: &Path, path: &str, known: &Known, rules: Rules) -> Looked {
    (std::fs::symlink_metadata(workdir.join(path)).map_or(Look::Changed, |meta| rules.look(known, &meta)), true)
}

/// The looks at `entries`, in their order.
fn looks_by_name(
    entries: &Arc<Vec<Place>>,
    paths: &Arc<String>,
    workdir: &Path,
    rules: Rules,
) -> impl Iterator<Item = Looked> {
    let (workdir, paths) = (workdir.to_path_buf(), Arc::clone(paths));
    let look = move |beyond_link: &mut HashMap<String, bool>, place: &Place| {
        let path = &paths[place.path.clone()];
        if let Some((folder, _)) = path.rsplit_once('/') {
            let known = beyond_link.get(folder).copied();
            let beyond = known.unwrap_or_else(|| {
                let found = leading_link(&workdir, path).is_some();
                beyond_link.insert(folder.to_string(), found);
                found
            });
            if beyond {
                return (Look::Changed, false);
            }
        }
        look_by_name(&workdir, path, &place.known, rules)
    };
    look_at_many(MANY_LOOKS, entries, 64, HashMap::<String, bool>::new, look)
}

/// [`looks_by_name`], which asks only for the files that are not clean by the listing of their folder.
fn looks_by_folder(
    entries: &Arc<Vec<Place>>,
    paths: &Arc<String>,
    workdir: &Path,
    rules: Rules,
) -> impl Iterator<Item = Looked> {
    // (the files of a folder need not follow each other: `a/b.c` is between `a/b` and `a/b/c`)
    let mut numbers: HashMap<&str, usize> = HashMap::new();
    let mut folders: Vec<Vec<usize>> = Vec::new();
    for (at, place) in entries.iter().enumerate() {
        let folder = paths[place.path.clone()].rsplit_once('/').map_or("", |(folder, _)| folder);
        let number = *numbers.entry(folder).or_insert(folders.len());
        if number == folders.len() {
            folders.push(Vec::new());
        }
        folders[number].push(at);
    }
    let folders = Arc::new(folders);
    let (all, paths, workdir) = (Arc::clone(entries), Arc::clone(paths), workdir.to_path_buf());
    let look = move |(): &mut (), those: &Vec<usize>| {
        let path_of = |at: usize| &paths[all[at].path.clone()];
        if leading_link(&workdir, path_of(those[0])).is_some() {
            return those.iter().map(|_| (Look::Changed, false)).collect::<Vec<_>>();
        }
        let files: Vec<(&str, &Known)> = those.iter().map(|at| (path_of(*at), &all[*at].known)).collect();
        let clean = clean_in_listing(&workdir, &files, rules);
        // Of a listing only "clean" is believed. The entry of a clean file stays as it was, with the old times, so that the next
        // look by name shows a change that the listing was late with. What a move replaces or removes is always asked by name: by
        // its proof, never here. (tests/native_refresh.rs, `a_change_that_a_listing_is_late_with_stays_visible`)
        let look = |((path, known), clean): (&(&str, &Known), bool)| match clean {
            true => (Look::Clean, false),
            false => look_by_name(&workdir, path, known, rules),
        };
        files.iter().zip(clean).map(look).collect()
    };
    let many = if entries.len() >= MANY_LOOKS { 2 } else { usize::MAX };
    let answers = look_at_many(many, &folders, 4, || (), look);
    let mut looks: Vec<(usize, Looked)> = folders.iter().flatten().copied().zip(answers.flatten()).collect();
    looks.sort_unstable_by_key(|(at, _)| *at);
    looks.into_iter().map(|(_, look)| look)
}

/// Which of `files`, all of one folder, are clean by what its listing says of them. That is all that a look by name says, but
/// Windows can be late with it: the size and the times that a file got through another name (a hard link), or that a program
/// gives it which still has it open, come into the listing when the file is next opened by this name, or closed. Nothing in the
/// listing tells which files these are.
///
/// A name that the listing spells in another way (other capitals, a short name) is not in it.
fn clean_in_listing(workdir: &Path, files: &[(&str, &Known)], rules: Rules) -> Vec<bool> {
    let mut clean = vec![false; files.len()];
    // (one file is asked by its name as fast)
    if files.len() < 2 {
        return clean;
    }
    let (folder, name_at) = files[0].0.rsplit_once('/').map_or(("", 0), |(folder, _)| (folder, folder.len() + 1));
    let Ok(listing) = std::fs::read_dir(workdir.join(folder)) else { return clean };
    let mut wanted: HashMap<&OsStr, usize> =
        files.iter().enumerate().map(|(at, (path, _))| (OsStr::new(&path[name_at..]), at)).collect();
    let most = if super::marks::tries("no-limit") { usize::MAX } else { NAMES_FOR_A_FILE * files.len() + NAMES_MORE };
    for file in listing.take(most).flatten() {
        if let Some(at) = wanted.remove(file.file_name().as_os_str())
            && let Ok(meta) = file.metadata()
        {
            clean[at] = rules.look(files[at].1, &meta) == Look::Clean;
        }
        if wanted.is_empty() {
            break;
        }
    }
    clean
}

/// Compares `entries` with their files, renews those that are clean, and returns the names of the ones that the write of the index
/// has to look at itself.
fn compare(
    txn: &mut IndexTxn,
    git: &Git,
    operation: &str,
    to_compare: ToCompare,
) -> Result<(Refreshed, HashSet<Vec<u8>>), Error> {
    let mut done = Refreshed::default();
    let mut unsure: HashSet<Vec<u8>> = HashSet::new();
    let Some(workdir) = txn.repo.workdir().map(Path::to_path_buf) else { return Ok((done, unsure)) };
    let rules = rules_of(txn);
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(0));

    let ToCompare { entries, paths, copies } = to_compare;
    let (entries, paths) = (Arc::new(entries), Arc::new(paths));
    let by_folders = BY_FOLDERS.get().unwrap_or(cfg!(windows) || super::marks::tries("by-folders"))
        && !super::marks::tries("by-names");
    let looks: Box<dyn Iterator<Item = Looked> + '_> = match by_folders {
        true => Box::new(looks_by_folder(&entries, &paths, &workdir, rules)),
        false => Box::new(looks_by_name(&entries, &paths, &workdir, rules)),
    };
    done.looked_at = entries.len();
    mark("files asked");

    // the content of the ones the stat data say nothing about, through the conversion of `git add`
    let names = std::cell::OnceCell::new();
    let mut to_read: Vec<(IndexEntry, Stat, bool, Plan)> = Vec::new();
    let mut renewed: Vec<IndexEntry> = Vec::new();
    for (at, (look, by_name)) in looks.enumerate() {
        done.by_name += usize::from(by_name);
        let path = &paths[entries[at].path.clone()];
        match look {
            Look::Clean => {}
            Look::Read { stat, racy } => {
                let entry = match copies.get(at) {
                    Some(copy) => copy_of(copy),
                    // (the index has not been edited since its entries were gone through)
                    None => match txn.index.get(entries[at].number).filter(|entry| entry.path == path.as_bytes()) {
                        Some(entry) => entry,
                        None => {
                            return Err(Error::from_str(&format!("the index changed while '{path}' was looked at")));
                        }
                    },
                };
                let plan = if entry.mode & 0o170000 == LINK {
                    Some(Plan::UNTOUCHED)
                } else {
                    let names = names.get_or_init(|| ConversionNames::new(git, &txn.repo, operation).ok());
                    names
                        .as_ref()
                        .and_then(|names| names.plan(operation, path, &IndexView::new(&txn.repo, &txn.index)).ok())
                };
                match plan {
                    Some(plan) => to_read.push((entry, stat, racy, plan)),
                    None if racy => renewed.push(smudged(entry)),
                    None => {
                        unsure.insert(entry.path);
                    }
                }
            }
            Look::Changed => {
                unsure.insert(path.into());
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
        let objects = super::Objects::of(&txn.repo);
        let answers = parallel_lent(
            to_read.iter().map(|(_, stat, ..)| u64::from(stat.size)).sum(),
            &to_read,
            &AtomicBool::new(false),
            Some(txn.repo.odb().ok()),
            || objects.open().ok(),
            |odb, (entry, before, _, plan)| {
                let path = name_of(entry);
                let id =
                    odb.as_ref().map(|odb| content_id(odb, &converter, &workdir, path, &entry.into(), *plan, symlinks));
                let after = std::fs::symlink_metadata(workdir.join(path)).ok()?;
                // (a file that was saved meanwhile is not known)
                (stat_of(&after) == *before).then_some(matches!(id, Some(Ok(id)) if id == entry.id))
            },
            &|| {},
            1,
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
                // the stat data are the file's and the content is not: size 0, so that later reads look at the content
                Some(false) if racy => renewed.push(smudged(entry)),
                Some(false) | None => {
                    unsure.insert(entry.path);
                }
            }
        }
    }
    txn.replace_entries(renewed)?;
    txn.look_at_young(young);
    Ok((done, unsure))
}

/// The path of an entry (checked to be text before).
fn name_of(entry: &IndexEntry) -> &str {
    std::str::from_utf8(&entry.path).unwrap_or_default()
}

fn smudged(mut entry: IndexEntry) -> IndexEntry {
    entry.file_size = 0;
    entry
}
