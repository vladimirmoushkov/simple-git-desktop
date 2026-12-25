//! What a sparse checkout adds to a write that brings the index, and maybe the files, to another tree.
//!
//! A [`Border`] is made under the index lock from the entries, the patterns and what the target changes. It says which
//! files go because they are outside and which come because they are inside again, as changes that the proof
//! (`worktree_guard`) and the writer treat like any others: a file is removed only when it is shown unchanged and is still so
//! at the moment it goes, and one is written only where nothing of the person is. Paths that stay outside are never looked at.
//! Afterwards [`Border::settle`] gives the entries what Git gives them, by a fresh look at the disk.

use super::checkout_guards::{Change, exact_entry};
use super::index_txn::IndexTxn;
use super::sparse::Rules;
use crate::process::unsupported_error;
use anyhow::Result;
use git2::{Index, IndexEntry, IndexTime, Oid};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

const GITLINK: u32 = 0o160000;

pub(super) const EXTENDED: u16 = 0x4000;
pub(super) const SKIP_WORKTREE: u16 = 0x4000;

/// Refuses while a link stands in the place of a folder above a left-out file and something behind it has the file's
/// name. Git follows such a link, takes the file for one that is there again and shows it as deleted; here a link is
/// never followed (see `sparse`), so what comes out would not be Git's. A link that hides no such name is no obstacle.
///
/// `index` is the one of the transaction, whose entries have lost the bit where their file is there.
pub(super) fn refuse_names_behind_a_link(workdir: &Path, index: &Index, operation: &str) -> Result<()> {
    // the entries of a folder follow each other
    let mut last: Option<(String, Option<String>)> = None;
    for entry in index
        .views()
        .map_err(|error| super::fatal(&error))?
        .iter()
        .filter(|entry| entry.flags_extended() & SKIP_WORKTREE != 0)
    {
        let Ok(path) = std::str::from_utf8(entry.path()) else { continue };
        let Some((folder, _)) = path.rsplit_once('/') else { continue };
        if last.as_ref().is_none_or(|(known, _)| known != folder) {
            last = Some((folder.to_string(), super::leading_link::leading_link(workdir, path)));
        }
        let Some((_, Some(link))) = &last else { continue };
        let why = match std::fs::symlink_metadata(workdir.join(path)) {
            Ok(_) => format!("something behind it has the name of '{path}'"),
            Err(error) if crate::not_there::is_absent(&error) => continue,
            Err(error) => format!("whether '{path}' is behind it cannot be told ({error})"),
        };
        return Err(unsupported_error(
            operation,
            format!(
                "the link '{link}' stands in the place of a folder outside the sparse checkout, and {why}; nothing was \
                 changed. Move the link away and try again"
            ),
        ));
    }
    Ok(())
}

/// Whether `core.sparseCheckout` is on: the move then has a [`Border`], made under the index lock.
pub(crate) fn is_on(repo: &git2::Repository, operation: &str) -> Result<bool> {
    super::sparse::is_on(repo, operation)
}

/// What a move will do to files as far as it can be told without the index lock, for a look ahead that decides nothing:
/// `changes` inside the patterns, and the files that come because they are inside again. (A [`Border`] says it for the move.)
pub(super) fn changes_ahead(repo: &git2::Repository, changes: Vec<Change>, operation: &str) -> Result<Vec<Change>> {
    let rules = Rules::read(repo, operation)?;
    let (false, false, Some(workdir)) = (rules.is_off(), matches!(rules, Rules::NoFile), repo.workdir()) else {
        return Ok(changes);
    };
    let changed: HashSet<&str> = changes.iter().map(|change| change.path.as_str()).collect();
    let index = repo.index().map_err(|error| super::fatal(&error))?;
    let arriving: Vec<Change> = index
        .iter()
        .filter(|entry| (entry.flags >> 12) & 3 == 0 && entry.flags_extended & SKIP_WORKTREE != 0)
        .filter(|entry| rules.contains(&entry.path))
        .filter_map(|entry| Some((String::from_utf8(entry.path).ok()?, (entry.id, entry.mode))))
        .filter(|(path, _)| !changed.contains(path.as_str()) && !is_there(workdir, path))
        .map(|(path, target)| Change { path, old: None, new: Some(target) })
        .collect();
    drop(changed);
    Ok(changes.into_iter().filter(|change| rules.contains(change.path.as_bytes())).chain(arriving).collect())
}

/// The object and the mode of an entry.
type Target = (Oid, u32);

/// The paths of one move that a sparse checkout treats in its own way.
pub(crate) struct Border {
    /// What the move does to files: the target's changes inside, a removal for each file that goes outside, an addition
    /// for each one that comes inside.
    changes: Vec<Change>,
    /// Outside, the entry has no bit: the file goes, and the entry is this afterwards.
    leaving: Vec<(String, Target)>,
    /// Those of `leaving` that the target does not change: one that cannot go stays, with a notice.
    may_stay: HashSet<String>,
    /// Inside, the entry has the bit: the file comes.
    arriving: HashSet<String>,
    /// Nothing is done on the disk; the entry is this afterwards (with or without the bit), or goes.
    settled: Vec<(String, Option<Target>, bool)>,
    /// `sparse.expectFilesOutsideOfPatterns`: files that come inside and are there already. They stay as they are.
    there_already: Vec<String>,
    /// The same where the target changes the file, which refuses the move.
    refused: Vec<String>,
}

impl Border {
    /// None when `core.sparseCheckout` is off. `changes`: from the commit that is left to the target.
    pub(crate) fn plan(txn: &IndexTxn, changes: &[Change], operation: &str) -> Result<Option<Border>> {
        let rules = Rules::read(&txn.repo, operation)?;
        if rules.is_off() {
            return Ok(None);
        }
        let Some(workdir) = txn.repo.workdir() else { return Ok(None) };
        refuse_names_behind_a_link(workdir, &txn.index, operation)?;
        let mut border = Border {
            changes: Vec::new(),
            leaving: Vec::new(),
            may_stay: HashSet::new(),
            arriving: HashSet::new(),
            settled: Vec::new(),
            there_already: Vec::new(),
            refused: Vec::new(),
        };
        // without a pattern file Git leaves every bit as it is and writes what the target changes
        if matches!(rules, Rules::NoFile) {
            border.changes = changes.to_vec();
            return Ok(Some(border));
        }
        let mut open: HashMap<&str, &Change> = changes.iter().map(|change| (change.path.as_str(), change)).collect();
        // the bits that the index file has, read when a submodule outside asks for them
        let mut before: Option<Index> = None;
        for entry in txn
            .index
            .views()
            .map_err(|error| super::fatal(&error))?
            .iter()
            .filter(|entry| (entry.flags() >> 12) & 3 == 0)
        {
            let has_bit = entry.flags_extended() & SKIP_WORKTREE != 0;
            let inside = rules.contains(entry.path());
            let Ok(path) = std::str::from_utf8(entry.path()) else {
                if inside == has_bit {
                    return Err(unsupported_error(
                        operation,
                        format!(
                            "'{}' is not valid UTF-8 text and would have to come or go; nothing was changed",
                            String::from_utf8_lossy(entry.path())
                        ),
                    ));
                }
                continue;
            };
            let change = open.remove(path);
            let now = (entry.id(), entry.mode());
            let target = change.map_or(Some(now), |change| change.new);
            match (inside, has_bit) {
                (true, false) => border.changes.extend(change.cloned()),
                (false, true) => {
                    if change.is_some() {
                        border.settled.push((path.to_string(), target, true));
                    }
                }
                (true, true) => match target {
                    None => border.settled.push((path.to_string(), None, false)),
                    // (there although it has the bit: only with `sparse.expectFilesOutsideOfPatterns`)
                    Some(_) if is_there(workdir, path) => match change {
                        Some(_) => border.refused.push(path.to_string()),
                        None => {
                            border.settled.push((path.to_string(), target, false));
                            border.there_already.push(path.to_string());
                        }
                    },
                    Some(_) => {
                        border.arriving.insert(path.to_string());
                        border.changes.push(Change { path: path.to_string(), old: None, new: target });
                    }
                },
                (false, false) if entry.mode() == GITLINK && holds_something(&workdir.join(path)) => {
                    // the folder of a submodule stays with all it holds; the entry has the bit when it had it in the file
                    if before.is_none() {
                        let ids = super::format_of(&txn.repo)?;
                        before = Some(ids.open_index(txn.index_path()).map_err(|error| super::fatal(&error))?);
                    }
                    let had_bit = before
                        .as_ref()
                        .and_then(|index| exact_entry(index, path))
                        .is_some_and(|entry| entry.flags_extended & SKIP_WORKTREE != 0);
                    border.settled.push((path.to_string(), target, had_bit));
                }
                (false, false) => {
                    border.changes.push(Change { path: path.to_string(), old: Some(now), new: None });
                    if change.is_none() {
                        border.may_stay.insert(path.to_string());
                    }
                    border.leaving.extend(target.map(|target| (path.to_string(), target)));
                }
            }
        }
        // what the target brings and the index does not have
        for change in changes.iter().filter(|change| open.contains_key(change.path.as_str())) {
            if change.new.is_some() && !rules.contains(change.path.as_bytes()) {
                border.settled.push((change.path.clone(), change.new, true));
            } else {
                border.changes.push(change.clone());
            }
        }
        border.changes.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Some(border))
    }

    /// The entries that the move changes without a look at the disk, with what each becomes.
    pub(super) fn outside(&self) -> Vec<(String, Option<Target>)> {
        self.settled.iter().map(|(path, target, _)| (path.clone(), *target)).collect()
    }

    /// What the move does to files.
    pub(super) fn changes(&self) -> &[Change] {
        &self.changes
    }

    /// The file comes because the patterns hold it now: its entry, which may be the target's already, is no reason to
    /// leave it out.
    pub(super) fn arrives(&self, path: &str) -> bool {
        self.arriving.contains(path)
    }

    /// The file only goes because it is outside: when it cannot, it stays and the move goes on.
    pub(super) fn may_stay(&self, path: &str) -> bool {
        self.may_stay.contains(path)
    }

    /// Files that refuse the move like files with changes.
    pub(super) fn refused(&self) -> &[String] {
        &self.refused
    }

    /// What the person is told: the files in `kept` were to go, those in `same` were there with the text that comes.
    pub(super) fn notices(&self, kept: &[String], same: &[String]) -> Vec<String> {
        let kept = kept.iter().map(|path| {
            format!("'{path}' is outside the sparse checkout; it is not as the index has it and was left as it is")
        });
        let there = self.there_already.iter().chain(same);
        kept.chain(there.map(|path| format!("'{path}' was there already and was left as it is"))).collect()
    }

    /// Gives the entries the end of the move, after the writer: the bit where the file is gone or was never looked at,
    /// none where a file is.
    pub(crate) fn settle(&self, txn: &mut IndexTxn) -> Result<(), git2::Error> {
        let Some(workdir) = txn.repo.workdir().map(Path::to_path_buf) else { return Ok(()) };
        // (looked at now: the writer leaves a file that was saved in between)
        let left: Vec<bool> = self.leaving.iter().map(|(path, _)| is_there(&workdir, path)).collect();
        let dropped = self.settled.iter().filter(|(_, target, _)| target.is_none());
        remove_empty_folders(&workdir, dropped.map(|(path, _, _)| path.as_str()));
        // (no look at the objects: in a partial clone those of files outside may be missing)
        txn.without_repository(|index| {
            // the ones that go first, so that a file and a folder of one name never meet
            for (path, _, _) in self.settled.iter().filter(|(_, target, _)| target.is_none()) {
                if exact_entry(index, path).is_some() {
                    index.remove(Path::new(path), 0)?;
                }
            }
            for path in &self.arriving {
                if let Some(entry) = exact_entry(index, path) {
                    set_bit(index, entry, false)?;
                }
            }
            for ((path, target), left) in self.leaving.iter().zip(left) {
                match exact_entry(index, path) {
                    Some(entry) => set_bit(index, entry, !left)?,
                    None => index.add(&entry_without_stat(path, *target, !left))?,
                }
            }
            for (path, target, bit) in &self.settled {
                let Some(target) = target else { continue };
                match exact_entry(index, path) {
                    Some(entry) if (entry.id, entry.mode) == *target => set_bit(index, entry, *bit)?,
                    _ => index.add(&entry_without_stat(path, *target, *bit))?,
                }
            }
            Ok(())
        })
    }
}

/// The paths a move touches: the target's changes, and what goes or comes with the patterns.
pub(crate) fn touched<'a>(changes: &'a [Change], border: Option<&'a Border>) -> impl Iterator<Item = &'a str> {
    let more = border.map_or(&[][..], |border| border.changes());
    changes.iter().chain(more).map(|change| change.path.as_str())
}

/// Whether something is at `path`, no link followed on the way. What cannot be told counts as there.
fn is_there(workdir: &Path, path: &str) -> bool {
    if super::leading_link::leading_link(workdir, path).is_some() {
        return false;
    }
    match std::fs::symlink_metadata(workdir.join(path)) {
        Ok(_) => true,
        Err(error) => !crate::not_there::is_absent(&error),
    }
}

/// Removes the folders above `paths`, whose entries the target drops, where they are empty: Git does so although the files
/// were not there. Only real folders below real folders, never through a link.
fn remove_empty_folders<'a>(workdir: &Path, paths: impl Iterator<Item = &'a str>) {
    let folders: BTreeSet<&str> =
        paths.flat_map(|path| path.match_indices('/').map(move |(at, _)| &path[..at])).collect();
    let mut real: HashSet<&str> = HashSet::new();
    // (a folder sorts before those in it)
    for folder in &folders {
        let below_a_real_one = folder.rsplit_once('/').is_none_or(|(above, _)| real.contains(above));
        if below_a_real_one && std::fs::symlink_metadata(workdir.join(folder)).is_ok_and(|meta| meta.is_dir()) {
            real.insert(folder);
        }
    }
    for folder in folders.iter().rev().filter(|folder| real.contains(**folder)) {
        // (one that holds anything stays: the system refuses it)
        let _ = std::fs::remove_dir(workdir.join(folder));
    }
}

/// Anything but nothing and an empty folder.
fn holds_something(folder: &Path) -> bool {
    match std::fs::read_dir(folder) {
        Ok(mut entries) => entries.next().is_some(),
        Err(error) => !crate::not_there::is_missing(&error),
    }
}

fn set_bit(index: &mut Index, mut entry: IndexEntry, bit: bool) -> Result<(), git2::Error> {
    if (entry.flags_extended & SKIP_WORKTREE != 0) == bit {
        return Ok(());
    }
    entry.flags_extended ^= SKIP_WORKTREE;
    entry.flags = if entry.flags_extended == 0 { entry.flags & !EXTENDED } else { entry.flags | EXTENDED };
    index.add(&entry)
}

/// An entry that says nothing about a file on the disk.
pub(super) fn entry_without_stat(path: &str, (id, mode): Target, left_out: bool) -> IndexEntry {
    let (flags, flags_extended) = if left_out { (EXTENDED, SKIP_WORKTREE) } else { (0, 0) };
    IndexEntry {
        ctime: IndexTime::new(0, 0),
        mtime: IndexTime::new(0, 0),
        dev: 0,
        ino: 0,
        mode,
        uid: 0,
        gid: 0,
        file_size: 0,
        id,
        flags,
        flags_extended,
        path: path.as_bytes().to_vec(),
    }
}
