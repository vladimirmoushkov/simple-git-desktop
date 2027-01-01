//! A switch of branches that stopped halfway: the disk was full, it was cancelled, the process was killed. Some files are
//! the other branch's by then, while HEAD and mostly the index are still those of the branch that is being left.
//!
//! The record of the move (`sgd-written`, see `worktree_writer.rs`) is the one place that tells of it. It names the branch,
//! and it counts for as long as one of its files stands in the folder as that branch has it and HEAD does not. Until the
//! switch is finished (by switching to the same branch again) a stash would take the branch's files for the person's, so
//! [`refuse`] stops it (tests/native_stopped_switch.rs).

use super::checkout_guards::{self, Change};
use super::head::HeadLock;
use super::index_txn::IndexTxn;
use super::lock_owner::{self, SwitchOwner};
use super::refs::HeadState;
use super::sparse_move::{Border, Conflicts, SKIP_WORKTREE, entry_without_stat};
use super::tree_paths::TreePaths;
use super::worktree_guard::{self, MoveRequest, Wording};
use super::worktree_writer::{GITLINK, Record, Token, Told, forget_record};
use crate::errors::git_error;
use crate::lfs::bring;
use crate::object_id::Format;
use crate::{Cancel, Git, RepositoryLocation, WriteKind};
use anyhow::Result;
use git2::{Index, Oid, Repository, RepositoryState};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

/// How many files are named; the search ends there.
const NAMED: usize = 5;

const OVERWRITTEN: &str = "would be overwritten by";

const OP: &str = "look for a switch that stopped";

/// A switch that stopped halfway. Its text (`Display`) says what happened and what can be done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoppedSwitch {
    /// The branch it was going to. None: the record is an older version's, which does not say what stopped.
    pub target: Option<String>,
    /// The branch the person is still on. None on a detached HEAD.
    pub current: Option<String>,
    /// The first files that already are the other branch's.
    pub files: Vec<String>,
    /// There are others.
    pub more: bool,
}

impl StoppedSwitch {
    fn back_to(&self) -> String {
        self.current.as_ref().map_or("the commit you are on".to_string(), |name| format!("'{name}'"))
    }

    fn named(&self) -> String {
        format!("{}{}", self.files.join(", "), if self.more { " and others" } else { "" })
    }
}

impl std::fmt::Display for StoppedSwitch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let files = self.named();
        match &self.target {
            Some(target) => write!(
                f,
                "The switch to '{target}' stopped halfway, and files in the working folder already belong to '{target}': \
                 {files}. Finish it first: switch to '{target}' again. Or go back to {}: the files it wrote become as they \
                 were, and what you changed since stays.",
                self.back_to()
            ),
            None => write!(
                f,
                "An earlier switch, pull or merge stopped halfway, and its record does not say which one it was. Files it \
                 wrote are still in the working folder: {files}. If it was a switch, switch to that branch again. Otherwise \
                 move these files out of the repository's folder, then discard their changes."
            ),
        }
    }
}

fn branch_of(repo: &Repository) -> Option<String> {
    match HeadState::read(repo) {
        Ok(HeadState::Branch { name, .. }) => Some(name),
        _ => None,
    }
}

fn entry_of(tree: Option<&mut TreePaths<'_>>, path: &str) -> Option<(Oid, u32)> {
    // (a folder is no entry of the index)
    let (id, mode) = tree?.get(path).ok()?.filter(|(_, mode)| *mode != 0o040_000)?;
    Some((id, if mode == 0o100664 { 0o100644 } else { mode }))
}

/// The switch that stopped halfway in the checkout of `repo`, if there is one. Without a record it costs one look for a
/// file.
pub(crate) fn find(git: &Git, repo: &Repository, cancel: &Cancel) -> Result<Option<StoppedSwitch>> {
    let Some(record) = Record::load(repo.path(), Format::of(repo).map_err(|e| super::fatal(&e))?) else {
        return Ok(None);
    };
    let target = match &record.told {
        Told::Switch(name) => Some(name.clone()),
        Told::Nothing => None,
        Told::Stash(_) | Told::Back | Told::Other => return Ok(None),
    };
    if lock_owner::is_running(repo.path()) {
        return Ok(None);
    }
    let head = repo.head().ok().and_then(|head| head.peel_to_tree().ok());
    let mut head = head.and_then(|tree| TreePaths::of(repo, tree.id()).ok());
    let mut in_head = |path: &str| entry_of(head.as_mut(), path);
    let index = repo.index().map_err(|e| super::fatal(&e))?;
    let look = worktree_guard::AsWritten::new(git, repo, &index, OP, cancel)?;
    let mut found = StoppedSwitch { target, current: branch_of(repo), files: Vec::new(), more: false };
    let removed = record.gone.iter().map(|path| (path, None));
    let mut written: Vec<_> = record.files.iter().map(|(path, entry)| (path, Some(*entry))).collect();
    written.sort_unstable_by_key(|(path, _)| *path);
    let outside = record.outside.iter().map(|(path, new)| (path, *new));
    let only_entries = record.files.len() + record.gone.len();
    for (at, (path, new)) in written.into_iter().chain(removed).chain(outside).enumerate() {
        cancel.check()?;
        let old = in_head(path);
        if old == new {
            continue;
        }
        // (the index can be the other branch's where the file is not: then a commit would take it)
        let entry = checkout_guards::exact_entry(&index, path);
        let staged = entry.as_ref().map(|entry| (entry.id, entry.mode));
        // (in a sparse checkout a file that is left out is not one that the switch removed)
        let left_out = entry.is_some_and(|entry| entry.flags_extended & SKIP_WORKTREE != 0) && !look.is_there(path);
        let stands = match new {
            _ if found.target.is_some() && staged == new => true,
            _ if at >= only_entries || left_out => false,
            None => is_gone(&look, &record, path),
            Some(new) if look.holds(path, new)? => true,
            // (an empty file can be anybody's, and long after)
            Some(new) if !look.is_empty(path) && is_cut(&look, &record, path, [Some(new), old]) => true,
            // (what the person changed after it was written is on top of the other branch's text)
            Some(_) if record.wrote.contains(path) && look.is_there(path) => match old {
                Some(old) => !look.holds(path, old)?,
                None => true,
            },
            Some(_) => false,
        };
        if stands {
            if found.files.len() == NAMED {
                found.more = true;
                break;
            }
            found.files.push(path.clone());
        }
    }
    Ok((!found.files.is_empty()).then_some(found))
}

/// Refuses an operation that would take the other branch's files for the person's. Nothing is changed.
pub(crate) fn refuse(git: &Git, repo: &Repository, cancel: &Cancel) -> Result<()> {
    match find(git, repo, cancel)? {
        Some(stopped) => Err(git_error(format!("{stopped} Nothing was changed."), 1)),
        None => Ok(()),
    }
}

/// [`refuse`] for a write that takes or moves what is in the folder, the index or HEAD. A merge or a pick that is in progress
/// can always be ended.
pub(crate) fn before_write(git: &Git, repo: &Repository, cancel: &Cancel) -> Result<()> {
    if repo.state() != RepositoryState::Clean {
        return Ok(());
    }
    refuse(git, repo, cancel)
}

/// A switch to any other branch than the one the stopped switch was going to would carry that one's files along.
pub(crate) fn refuse_another(git: &Git, repo: &Repository, name: &str, cancel: &Cancel) -> Result<()> {
    match find(git, repo, cancel)? {
        Some(stopped) if stopped.target.as_deref().is_some_and(|target| target != name) => {
            Err(git_error(format!("{stopped} Nothing was changed."), 1))
        }
        _ => Ok(()),
    }
}

/// The refusal of a second try to go to `target`, which `error` is: with what can be done when files were changed since the
/// first one stopped and it is not known whether that was on `target`'s text (after a kill). Nothing can be discarded, committed
/// or stashed until then, so none of it is advised, and not by Git's own words below either.
pub(crate) fn explained(git: &Git, repo: &Repository, target: &str, error: anyhow::Error) -> anyhow::Error {
    let stopped = if error.is::<crate::GitError>() { find(git, repo, &Cancel::new()).ok().flatten() } else { None };
    explained_by(stopped.as_ref(), target, error)
}

/// [`explained`] for a caller that has the locks, and asked before it took them.
pub(crate) fn explained_by(stopped: Option<&StoppedSwitch>, target: &str, error: anyhow::Error) -> anyhow::Error {
    let Some(refusal) = error.downcast_ref::<crate::GitError>().filter(|e| e.message.contains(OVERWRITTEN)) else {
        return error;
    };
    match stopped {
        Some(stopped) if stopped.target.as_deref() == Some(target) => git_error(
            format!(
                "The switch to '{target}' stopped halfway, and these files were changed since. Move your versions out of \
                 the repository's folder, then switch to '{target}' again or go back to {}. Nothing was changed.\n\n{}",
                stopped.back_to(),
                refusal.message.replace(&format!("{}\n", Wording::SWITCH.keep_advice), "")
            ),
            refusal.exit_code,
        ),
        _ => error,
    }
}

/// `outside`: the paths whose entries have no file on the disk.
fn set_entries(txn: &mut IndexTxn, entries: &[(&str, Option<(Oid, u32)>)], outside: &HashSet<&str>) -> Result<()> {
    // What goes comes first: a file can be in the way of a folder.
    let (come, go): (Vec<_>, Vec<_>) = entries.iter().partition(|(_, entry)| entry.is_some());
    // (no look at the objects: a file of the other branch can be missing, and nothing of it is needed)
    txn.without_repository(|index| {
        for (path, entry) in go.into_iter().chain(come) {
            if checkout_guards::exact_entry(index, path).map(|now| (now.id, now.mode)) == entry {
                continue;
            }
            match entry {
                Some(entry) => index.add(&entry_without_stat(path, entry, outside.contains(path)))?,
                None => index.remove(Path::new(path), 0)?,
            }
        }
        Ok(())
    })
    .map_err(|e| super::fatal(&e))
}

/// Whether what the switch removed at `path` is not there: nothing is, or the folder with the files that it put there.
fn is_gone(look: &worktree_guard::AsWritten<'_>, record: &Record, path: &str) -> bool {
    let below = |file: &String| file.strip_prefix(path).is_some_and(|rest| rest.starts_with('/'));
    !look.is_there(path) || (look.is_folder(path) && record.files.keys().any(below))
}

/// Whether the process was killed while it wrote the file: it has only the beginning of either branch's text, and the record
/// does not say that it was done. (Nothing of the person's is in it: the whole text is in the repository.)
fn is_cut(look: &worktree_guard::AsWritten<'_>, record: &Record, path: &str, sides: [Option<(Oid, u32)>; 2]) -> bool {
    !record.wrote.contains(path) && sides.into_iter().flatten().any(|side| look.is_begun(path, side))
}

/// Whether a switch to `name` stopped here, so that [`remove_cut_files`] has to look before the proof.
pub(crate) fn is_to(repo: &Repository, name: &str) -> bool {
    let record = Format::of(repo).ok().and_then(|ids| Record::load(repo.path(), ids));
    record.is_some_and(|record| matches!(&record.told, Told::Switch(target) if target == name))
}

/// Removes the files that a switch was killed over, so that the same switch can write them. Under the locks: nobody writes
/// them now.
pub(crate) fn remove_cut_files(git: &Git, repo: &Repository, index: &Index, cancel: &Cancel) -> Result<()> {
    let Some(record) = Record::load(repo.path(), Format::of(repo).map_err(|e| super::fatal(&e))?) else {
        return Ok(());
    };
    let head = HeadState::read(repo)?.commit().and_then(|id| repo.find_commit(id).ok());
    let mut tree = head.and_then(|commit| TreePaths::of(repo, commit.tree_id()).ok());
    let look = worktree_guard::AsWritten::new(git, repo, index, super::branches::SWITCH, cancel)?;
    for (path, new) in &record.files {
        cancel.check()?;
        if is_cut(&look, &record, path, [Some(*new), entry_of(tree.as_mut(), path)]) {
            look.remove(path)?;
        }
    }
    Ok(())
}

const BACK: &str = "go back from a switch that stopped";

/// Takes back what a switch that stopped has written: the files that are still exactly as its record says get HEAD's text
/// again, what it added goes, and what it removed comes back where nothing is now. What was changed since stays and is
/// named in the answer, and so is a file the person has staged something else for. After that there is no stopped switch any
/// more; where a file could not be put back, it is an error and can be tried again.
///
/// One run of [`bring::rounds`]. A large file whose content can't be had gets its pointer.
pub(crate) fn go_back(
    git: &Git,
    location: &RepositoryLocation,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<Vec<String>> {
    cancel.check()?;
    let repo = super::open_for_write(git, location, BACK)?;
    super::interrupted_merge::before_write(&repo, BACK)?;
    let head = HeadState::read(&repo)?;
    let mut owner = SwitchOwner::claim(repo.path(), BACK)?;
    let lock = HeadLock::take(&repo, BACK)?;
    owner.locked_head(lock.lock_file())?;
    lock.verify(&head)?;
    let mut txn = IndexTxn::begin_in(&repo, BACK, None)?;
    owner.locked_index(&repo.path().join("index.lock"))?;
    checkout_guards::refuse_unmerged(&txn.index)?;
    let git_dir = repo.path().to_path_buf();
    let ids = Format::of(&repo).map_err(|e| super::fatal(&e))?;
    let record = Record::load(&git_dir, ids).filter(|record| matches!(record.told, Told::Switch(_)));
    let Some(record) = record else {
        return Err(git_error("fatal: no switch has stopped halfway here; nothing was changed", 1));
    };
    let mut tree = match head.commit() {
        Some(id) => {
            let tree = repo.find_commit(id).and_then(|commit| TreePaths::of(&repo, commit.tree_id()));
            Some(tree.map_err(|e| super::fatal(&e))?)
        }
        None => None,
    };

    let mut paths: BTreeMap<&str, Option<(Oid, u32)>> = record.gone.iter().map(|path| (path.as_str(), None)).collect();
    paths.extend(record.files.iter().map(|(path, new)| (path.as_str(), Some(*new))));
    let mut changes: Vec<Change> = Vec::new();
    let mut entries: Vec<(&str, Option<(Oid, u32)>)> = Vec::new();
    let mut left: Vec<String> = Vec::new();
    let mut is_saved = false;
    {
        let look = worktree_guard::AsWritten::new(git, &repo, &txn.index, BACK, cancel)?;
        for (path, new) in paths {
            cancel.check()?;
            let old = entry_of(tree.as_mut(), path);
            if old == new {
                continue;
            }
            let staged = checkout_guards::exact_entry(&txn.index, path).map(|entry| (entry.id, entry.mode));
            is_saved |= staged == new;
            let is = |state: Option<(Oid, u32)>| match state {
                None => Ok(is_gone(&look, &record, path)),
                Some(state) => look.holds(path, state),
            };
            // (cut off on the way there or on an earlier way back; or its old version had gone and the new one was not begun)
            let left_out = checkout_guards::exact_entry(&txn.index, path)
                .is_some_and(|entry| entry.flags_extended & SKIP_WORKTREE != 0);
            let is_both = old.is_some() && new.is_some() && !left_out;
            let is_missing = is_both && !record.wrote.contains(path) && !look.is_there(path);
            if (staged == old || staged == new) && (is_missing || is_cut(&look, &record, path, [new, old])) {
                look.remove(path)?;
                entries.push((path, None));
                if old.is_some() {
                    changes.push(Change { path: path.to_string(), old: None, new: old });
                }
                continue;
            }
            let submodule = [old, new].iter().flatten().any(|(_, mode)| *mode == GITLINK);
            if staged != old && staged != new {
                left.push(format!("{path} has staged changes and stays as you have it"));
            } else if !submodule && is(new)? {
                entries.push((path, new));
                changes.push(Change { path: path.to_string(), old: new, new: old });
            } else {
                // (a file that a sparse checkout leaves out is not there, and that is no change)
                let entry = checkout_guards::exact_entry(&txn.index, path);
                let left_out = entry.is_some_and(|entry| entry.flags_extended & SKIP_WORKTREE != 0);
                if !submodule && !(left_out && !look.is_there(path)) && !is(old)? {
                    left.push(format!("{path} was changed after the switch stopped, and stays as you have it"));
                }
                entries.push((path, old));
            }
        }
        // (nothing is on the disk of these: the entry goes back where the switch has saved its own)
        for (path, new) in &record.outside {
            let old = entry_of(tree.as_mut(), path);
            let staged = checkout_guards::exact_entry(&txn.index, path).map(|entry| (entry.id, entry.mode));
            if old != *new && staged == *new {
                is_saved = true;
                entries.push((path, *new));
                changes.push(Change { path: path.clone(), old: *new, new: old });
            }
        }
    }
    let outside: HashSet<&str> = record.outside.iter().map(|(path, _)| path.as_str()).collect();
    let request = MoveRequest {
        git,
        location,
        operation: BACK,
        wording: Wording::WAY_BACK,
        changes: &changes,
        reading: crate::lfs::store::Reading::that_ends_a_conflict(cancel),
    };
    // The proof is that of any move: the index it sees is as the switch leaves it for the files that go back, and as HEAD
    // has it for the others. (That index is not saved.)
    let from = bring::From {
        commit: head.commit().unwrap_or_else(|| ids.zero()),
        reference: None,
        remote: bring::Remote::AsSet,
        stays: bring::NOTHING,
    };
    let prove = |txn: &mut IndexTxn, round: bring::Round<'_>| -> Result<(Token, Option<Border>)> {
        set_entries(txn, &entries, &outside)?;
        let border = Border::plan(txn, &changes, &Conflicts::nothing_is_merged(), BACK)?;
        let token = bring::listed_or_pointers(&request.reading, &from, round, || {
            worktree_guard::prove_move_across(&request, &txn.repo, &txn.index, border.as_ref())
        })?;
        Ok((token.of_way_back(), border))
    };
    let (mut token, mut border) = prove(&mut txn, round)?;
    if is_saved {
        // The switch had saved its index. HEAD's is saved before the first file goes back: a stop on the way then leaves what
        // a switch leaves that stopped among the files, and both ways stay open.
        let of_head: Vec<_> = entries.iter().map(|(path, _)| (*path, entry_of(tree.as_mut(), path))).collect();
        set_entries(&mut txn, &of_head, &outside)?;
        txn.commit().map_err(|error| {
            git_error(format!("fatal: the index could not be saved ({}); nothing was changed", error.message()), 128)
        })?;
        txn = IndexTxn::begin_in(&repo, BACK, None)?;
        owner.locked_index(&repo.path().join("index.lock"))?;
        // (the index is saved: too late to begin again)
        (token, border) = prove(&mut txn, round.without_asking())?;
    }
    cancel.check()?;
    let again = |what: String| {
        super::partial_error(BACK, format!("{what} Nothing of yours is lost: go back again, or finish the switch."))
    };
    let applied = match txn.move_files(token, None) {
        Ok(applied) => applied,
        Err(stopped) if stopped.changed => {
            return Err(again(format!("Only some files were put back. Cause: {}.", stopped.cause)));
        }
        Err(stopped) => {
            let error = git_error(format!("fatal: {}; no file was changed", stopped.cause), 128);
            return Err(stopped.unchanged(error));
        }
    };
    txn.mark_fresh(applied.written.iter().cloned());
    let settled = border.map_or(Ok(()), |border| border.settle(&mut txn));
    settled.and_then(|()| txn.commit_if_changed()).map_err(|error| {
        again(format!("The files were put back, but the index could not be saved ({}).", error.message()))
    })?;
    let index = repo.read_index().map_err(|e| super::fatal(&e))?;
    let look = worktree_guard::AsWritten::new(git, &repo, &index, BACK, &Cancel::new())?;
    let mut stuck = Vec::new();
    for change in &changes {
        let entry = checkout_guards::exact_entry(&index, &change.path);
        if entry.is_some_and(|entry| entry.flags_extended & SKIP_WORKTREE != 0) {
            continue;
        }
        let still = match change.old {
            Some(new) => look.holds(&change.path, new)?,
            None => !look.is_there(&change.path),
        };
        if still {
            stuck.push(change.path.clone());
        }
    }
    left.extend(applied.notices);
    left.extend(request.reading.notices());
    if !stuck.is_empty() {
        return Err(again(format!(
            "These files could not be put back: {}. A program may be using them ({}).",
            stuck.join(", "),
            left.join("; ")
        )));
    }
    forget_record(&git_dir);
    Ok(left)
}

impl Git {
    /// Goes back from the switch that stopped halfway to the branch the person is on ([`Git::stopped_switch`]). The answer
    /// names the files that stay as they are.
    pub fn leave_stopped_switch(&self, location: &RepositoryLocation, cancel: &Cancel) -> Result<Vec<String>> {
        self.in_write_lock_with_large_files(location, WriteKind::Switch, cancel, None, |round| {
            go_back(self, location, cancel, round)
        })
    }

    /// The switch of this checkout that stopped halfway, or None. No file of the person's is changed; the record of a switch
    /// of which nothing is left in the folder goes, so that a later edit is not taken for one of the other branch's file.
    pub fn stopped_switch(&self, location: &RepositoryLocation, cancel: &Cancel) -> Result<Option<StoppedSwitch>> {
        if location.is_bare || !super::worktree_writer::has_record(&location.git_directory) {
            return Ok(None);
        }
        let repo = Repository::open(&location.git_directory).map_err(|e| super::fatal(&e))?;
        let record = || std::fs::read(location.git_directory.join(super::worktree_writer::RECORD)).ok();
        let before = record();
        let found = find(self, &repo, cancel)?;
        if found.is_none()
            && let Some(before) = before
            && before.windows(6).any(|word| word == b"\nto - ")
            && !self.write_in_progress(location)
            && !lock_owner::is_owned(repo.path())
        {
            // Under the lock of the writes of this app and as the owner of a switch: another try of the same switch writes
            // the same bytes. Whoever is at work now leaves the record there, and the next look asks again.
            let _ = self.in_write_lock(location, WriteKind::Switch, cancel, None, || {
                let _owner = SwitchOwner::claim(repo.path(), OP)?;
                if record() == Some(before) {
                    super::worktree_writer::forget_record(&location.git_directory);
                }
                Ok(())
            });
        }
        Ok(found)
    }
}
