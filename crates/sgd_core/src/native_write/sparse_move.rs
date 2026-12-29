//! What a sparse checkout adds to a write that brings the index, and maybe the files, to another tree.
//!
//! A [`Border`] is made under the index lock from the entries, the patterns and what the target changes. It says which
//! files go because they are outside and which come because they are inside again, as changes that the proof
//! (`worktree_guard`) and the writer treat like any others: a file is removed only when it is shown unchanged and is still so
//! at the moment it goes, and one is written only where nothing of the person is. Paths that stay outside are never looked at.
//! Afterwards [`Border::settle`] gives the entries what Git gives them, by a fresh look at the disk.

use super::checkout_guards::{Change, exact_entry};
use super::index_txn::IndexTxn;
use super::lock_owner::file_identity;
use super::present::Walk;
use super::sparse::{InOrder, Rules};
use super::worktree_writer::fold_name;
use crate::process::unsupported_error;
use anyhow::Result;
use git2::{Index, IndexEntry, IndexTime, Oid};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

const GITLINK: u32 = 0o160000;

pub(super) const EXTENDED: u16 = 0x4000;
pub(crate) const SKIP_WORKTREE: u16 = 0x4000;

/// Refuses while a link stands in the place of a folder above a left-out file and something behind it has the file's
/// name. Git follows such a link, takes the file for one that is there again and shows it as deleted; here a link is
/// never followed (see `sparse`), so what comes out would not be Git's. A link that hides no such name is no obstacle.
///
/// `index` is the one of the transaction, whose entries have lost the bit where their file is there.
pub(super) fn refuse_names_behind_a_link(workdir: &Path, index: &Index, operation: &str) -> Result<()> {
    let mut links = Links::new(workdir, operation);
    for entry in index.views().map_err(|error| super::fatal(&error))?.iter() {
        if entry.flags_extended() & SKIP_WORKTREE != 0 {
            links.refuse_a_name_behind_one(entry.path())?;
        }
    }
    Ok(())
}

/// The links in the place of folders above left-out files, for one pass over the entries: a folder that is not there is
/// looked at once, however many folders and files the index has below it.
struct Links<'a> {
    workdir: &'a Path,
    operation: &'a str,
    /// (a folder that cannot be looked at is no link that can be told, and has no part in this question)
    walk: Walk<'a>,
}

impl<'a> Links<'a> {
    fn new(workdir: &'a Path, operation: &'a str) -> Links<'a> {
        Links { workdir, operation, walk: Walk::new(workdir, &|_, _| Ok(())) }
    }

    /// [`refuse_names_behind_a_link`] for the left-out entry `path`.
    fn refuse_a_name_behind_one(&mut self, path: &[u8]) -> Result<()> {
        let Ok(path) = std::str::from_utf8(path) else { return Ok(()) };
        let Some(link) = self.walk.link_above(path.as_bytes())?.map(|link| &path[..link.len()]) else { return Ok(()) };
        let why = match std::fs::symlink_metadata(self.workdir.join(path)) {
            Ok(_) => format!("something behind it has the name of '{path}'"),
            Err(error) if crate::not_there::is_absent(&error) => return Ok(()),
            Err(error) => format!("whether '{path}' is behind it cannot be told ({error})"),
        };
        Err(unsupported_error(
            self.operation,
            format!(
                "the link '{link}' stands in the place of a folder outside the sparse checkout, and {why}; nothing was \
                 changed. Move the link away and try again"
            ),
        ))
    }
}

/// Whether `core.sparseCheckout` is on: the move then has a [`Border`], made under the index lock.
pub(crate) fn is_on(repo: &git2::Repository, operation: &str) -> Result<bool> {
    super::sparse::is_on(repo, operation)
}

/// The paths whose conflict begins or ends with a move. The person has to see these files, so they come to the disk wherever
/// they are, and what they need is asked for like that of a file inside. A move always says which they are: one left out
/// would be a conflict without a file.
pub(crate) struct Conflicts<'a>(HashSet<&'a [u8]>);

impl<'a> Conflicts<'a> {
    /// The move goes to a commit that is there already (a switch, a fast-forward): nothing is merged.
    pub(crate) fn nothing_is_merged() -> Conflicts<'static> {
        Conflicts(HashSet::new())
    }

    /// The paths with stages, which may be none.
    pub(crate) fn at(paths: impl IntoIterator<Item = &'a [u8]>) -> Conflicts<'a> {
        Conflicts(paths.into_iter().collect())
    }

    fn hold(&self, path: &[u8]) -> bool {
        self.0.contains(path)
    }
}

/// What a move will do to files as far as it can be told without the index lock, for a look ahead that decides nothing:
/// `changes` inside the patterns, and the files that come because they are inside again. (A [`Border`] says it for the move.)
pub(super) fn changes_ahead(
    repo: &git2::Repository,
    changes: Vec<Change>,
    conflicts: &Conflicts<'_>,
    operation: &str,
) -> Result<Vec<Change>> {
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
    let comes = |change: &Change| {
        let path = change.path.as_bytes();
        rules.contains(path) || conflicts.hold(path)
    };
    Ok(changes.into_iter().filter(comes).chain(arriving).collect())
}

/// The changes of a move, to be found by the entries of the index, which are many more. The next entry nearly always lies
/// between the same two changes as the last one, and is then found not to be changed by comparing it with these. In an index
/// that is sorted in another way (`core.ignoreCase`) it is searched for.
struct Open<'a> {
    /// By their paths, each with whether an entry had it.
    changes: Vec<(&'a Change, bool)>,
    /// How many of them come before the last path that was asked for.
    before: usize,
}

impl<'a> Open<'a> {
    fn new(changes: &'a [Change]) -> Open<'a> {
        let mut changes: Vec<(&Change, bool)> = changes.iter().map(|change| (change, false)).collect();
        changes.sort_by(|a, b| a.0.path.cmp(&b.0.path));
        Open { changes, before: 0 }
    }

    fn take(&mut self, path: &str) -> Option<&'a Change> {
        let is_here = (self.before == 0 || self.changes[self.before - 1].0.path.as_str() < path)
            && self.changes.get(self.before).is_none_or(|(change, _)| path <= change.path.as_str());
        if !is_here {
            self.before = self.changes.partition_point(|(change, _)| change.path.as_str() < path);
        }
        let (change, is_taken) = self.changes.get_mut(self.before)?;
        (change.path == path && !std::mem::replace(is_taken, true)).then_some(*change)
    }

    /// Those that no entry had.
    fn left(&self) -> impl Iterator<Item = &'a Change> {
        self.changes.iter().filter(|(_, is_taken)| !is_taken).map(|(change, _)| *change)
    }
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
    /// In conflict and outside, and the file is there without the bit.
    there_in_conflict: Vec<String>,
    /// Outside, and it has a file afterwards all the same, because [`Conflicts`] holds it.
    brought: Vec<String>,
}

impl Border {
    /// None when `core.sparseCheckout` is off. `changes`: from the commit that is left to the target.
    pub(crate) fn plan(
        txn: &IndexTxn,
        changes: &[Change],
        conflicts: &Conflicts<'_>,
        operation: &str,
    ) -> Result<Option<Border>> {
        let rules = Rules::read(&txn.repo, operation)?;
        if rules.is_off() {
            return Ok(None);
        }
        let Some(workdir) = txn.repo.workdir() else { return Ok(None) };
        let mut border = Border {
            changes: Vec::new(),
            leaving: Vec::new(),
            may_stay: HashSet::new(),
            arriving: HashSet::new(),
            settled: Vec::new(),
            there_already: Vec::new(),
            refused: Vec::new(),
            there_in_conflict: Vec::new(),
            brought: Vec::new(),
        };
        // without a pattern file Git leaves every bit as it is and writes what the target changes
        if matches!(rules, Rules::NoFile) {
            refuse_names_behind_a_link(workdir, &txn.index, operation)?;
            border.changes = changes.to_vec();
            return Ok(Some(border));
        }
        let mut open = Open::new(changes);
        let mut in_order = InOrder::new(&rules);
        let mut links = Links::new(workdir, operation);
        for entry in txn.index.views().map_err(|error| super::fatal(&error))?.iter() {
            let has_bit = entry.flags_extended() & SKIP_WORKTREE != 0;
            if has_bit {
                links.refuse_a_name_behind_one(entry.path())?;
            }
            if (entry.flags() >> 12) & 3 != 0 {
                continue;
            }
            // (the person has to see a file in conflict, so it comes to the disk wherever it is)
            let in_conflict = conflicts.hold(entry.path());
            let outside = !in_order.contains(entry.path());
            let inside = in_conflict || !outside;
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
            if in_conflict && outside && !has_bit && is_there(workdir, path) {
                border.there_in_conflict.push(path.to_string());
            }
            let change = open.take(path);
            if in_conflict && outside {
                border.brought.push(path.to_string());
            }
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
                    // the folder of a submodule stays with all it holds, and the entry has the bit all the same
                    border.settled.push((path.to_string(), target, true));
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
        for change in open.left() {
            let path = change.path.as_bytes();
            let outside = change.new.is_some() && !rules.contains(path);
            if outside && !conflicts.hold(path) {
                border.settled.push((change.path.clone(), change.new, true));
            } else {
                border.brought.extend(outside.then(|| change.path.clone()));
                border.changes.push(change.clone());
            }
        }
        border.changes.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Some(border))
    }

    /// For a move that leaves conflicts behind: Git takes the file of such a path away and the person has a conflict with
    /// nothing to look at, so it is refused before anything changes. A file that is changed stays, with Git too, and
    /// the proof refuses the move if it would write there.
    pub(crate) fn refuse_conflicts_without_a_file(&self, txn: &IndexTxn, operation: &str) -> Result<()> {
        if self.there_in_conflict.is_empty() {
            return Ok(());
        }
        let mut options = git2::DiffOptions::new();
        options.disable_pathspec_match(true);
        for path in &self.there_in_conflict {
            options.pathspec(path).map_err(|error| super::fatal(&error))?;
        }
        let changed = txn
            .repo
            .diff_index_to_workdir(Some(&txn.index), Some(&mut options))
            .map_err(|error| super::fatal(&error))?;
        let changed: HashSet<&[u8]> = changed.deltas().filter_map(|delta| delta.old_file().path_bytes()).collect();
        let Some(path) = self.there_in_conflict.iter().find(|path| !changed.contains(path.as_bytes())) else {
            return Ok(());
        };
        Err(unsupported_error(
            operation,
            format!(
                "'{path}' is outside the sparse checkout, its file is there all the same, and it would be in conflict: Git \
                 would take the file away and leave the conflict without one. Nothing was changed. Make its folder part of \
                 the sparse checkout, or remove the file, and try again"
            ),
        ))
    }

    /// Leaves every file alone that `changes` does not name: for a move after which the files are not laid out by the patterns.
    pub(crate) fn keep_to(&mut self, changes: &[Change]) {
        let named: HashSet<&str> = changes.iter().map(|change| change.path.as_str()).collect();
        self.changes.retain(|change| named.contains(change.path.as_str()));
        self.leaving.retain(|(path, _)| named.contains(path.as_str()));
        self.may_stay.clear();
        self.arriving.retain(|path| named.contains(path.as_str()));
        self.settled.retain(|(path, _, _)| named.contains(path.as_str()));
        self.there_already.clear();
    }

    /// Files inside that the index marks as left out although they are there (`sparse.expectFilesOutsideOfPatterns`). Nobody
    /// has looked at them.
    pub(crate) fn there_already(&self) -> &[String] {
        &self.there_already
    }

    /// Files outside that the move puts on the disk because it was told to.
    pub(crate) fn brought(&self) -> &[String] {
        &self.brought
    }

    /// The entries that the move changes without a look at the disk, with what each becomes.
    pub(crate) fn outside(&self) -> Vec<(String, Option<Target>)> {
        self.settled.iter().map(|(path, target, _)| (path.clone(), *target)).collect()
    }

    /// What the move does to files.
    pub(crate) fn changes(&self) -> &[Change] {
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
        // (the writer has made the folder of a submodule that comes)
        let come = self.changes.iter().filter(|change| change.new.is_some_and(|(_, mode)| mode == GITLINK));
        let submodules: Vec<&str> = come.map(|change| change.path.as_str()).collect();
        remove_empty_folders(&workdir, dropped.map(|(path, _, _)| path.as_str()), &submodules);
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

/// Takes the bit off those of `paths` whose file is there. A stash that comes back leaves a file of the person where it is
/// when it only stages a new one of that name outside. (A folder of that name is not the file, and without the bit the file
/// would show as deleted. It is all that there is of a submodule.)
pub(crate) fn show_what_is_there<'a>(
    txn: &mut IndexTxn,
    paths: impl Iterator<Item = &'a str>,
) -> Result<(), git2::Error> {
    let Some(workdir) = txn.repo.workdir().map(Path::to_path_buf) else { return Ok(()) };
    let is_a_folder = |path: &str| std::fs::symlink_metadata(workdir.join(path)).is_ok_and(|meta| meta.is_dir());
    let there: Vec<(&str, bool)> =
        paths.filter(|path| is_there(&workdir, path)).map(|path| (path, is_a_folder(path))).collect();
    txn.without_repository(|index| {
        for (path, is_folder) in there {
            if let Some(entry) = exact_entry(index, path)
                && (!is_folder || entry.mode == GITLINK)
            {
                set_bit(index, entry, false)?;
            }
        }
        Ok(())
    })
}

/// The paths a move touches: the target's changes, and what goes or comes with the patterns.
pub(crate) fn touched<'a>(changes: &'a [Change], border: Option<&'a Border>) -> impl Iterator<Item = &'a str> {
    let more = border.map_or(&[][..], |border| border.changes());
    changes.iter().chain(more).map(|change| change.path.as_str())
}

/// Whether something is at `path`, no link followed on the way. What cannot be told counts as there.
pub(crate) fn is_there(workdir: &Path, path: &str) -> bool {
    if super::leading_link::leading_link(workdir, path).is_some() {
        return false;
    }
    match std::fs::symlink_metadata(workdir.join(path)) {
        Ok(_) => true,
        Err(error) => !crate::not_there::is_absent(&error),
    }
}

/// Removes the folders above `paths`, whose entries the target drops, where they are empty: Git does so although the files
/// were not there. Only real folders below real folders, never through a link, and not the folder of one of `submodules`:
/// it is empty until the submodule is checked out, and without it the submodule shows as deleted.
pub(crate) fn remove_empty_folders<'a>(workdir: &Path, paths: impl Iterator<Item = &'a str>, submodules: &[&str]) {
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
    let submodules: HashMap<String, &str> = submodules.iter().map(|path| (fold_name(path), *path)).collect();
    // (written in another way, it is the same folder where the disk says so)
    let is_a_submodules = |folder: &str| {
        let submodule = if submodules.is_empty() { None } else { submodules.get(&fold_name(folder)) };
        submodule.is_some_and(|path| {
            *path == folder || file_identity(&workdir.join(path)) == file_identity(&workdir.join(folder))
        })
    };
    for folder in folders.iter().rev().filter(|folder| real.contains(**folder) && !is_a_submodules(folder)) {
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
pub(crate) fn entry_without_stat(path: &str, (id, mode): Target, left_out: bool) -> IndexEntry {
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

#[cfg(test)]
mod tests {
    use super::{Change, Open};

    /// The index may be sorted without regard to case, and then the entries do not come in the order of the changes.
    #[test]
    fn a_change_is_found_once_in_any_order_of_the_entries() {
        let change = |path: &str| Change { path: path.to_string(), old: None, new: None };
        let changes = ["b/x", "a", "B/y", "new", "b/x.c", "zz"].map(change);
        let mut entries = vec!["B/y", "a", "a/b", "b", "b/w", "b/x", "b/x.c", "c", "y", "zz", "zzz"];
        for order in ["bytes", "backwards", "without case"] {
            match order {
                "backwards" => entries.reverse(),
                "without case" => entries.sort_by_key(|path| path.to_ascii_lowercase()),
                _ => {}
            }
            let mut open = Open::new(&changes);
            for path in &entries {
                let known = changes.iter().any(|change| change.path == *path);
                assert_eq!(open.take(path).map(|change| change.path.as_str()), known.then_some(*path), "{order}");
            }
            assert!(open.take("a").is_none(), "{order}: taken twice");
            assert_eq!(open.left().map(|change| change.path.as_str()).collect::<Vec<_>>(), ["new"], "{order}");
        }
        assert!(Open::new(&[]).take("a").is_none());
    }
}
