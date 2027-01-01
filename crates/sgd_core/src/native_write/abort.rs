//! Going back to a commit without losing what is not part of it: `git reset --merge`, as the abort of a cherry-pick and
//! of a merge run it.
//!
//! Everything is decided under `index.lock` and before the first file changes. The files come first and the index after
//! them, and a stop in between can be repeated: the record of the first try says which files it wrote.

use super::checkout_guards::{Change, Leaf, exact_entry};
use super::config_text::with_notices;
use super::failpoint;
use super::guards::IndexView;
use super::head::{HeadLock, LogEntry};
use super::hooks::{HookSet, RefTransaction, Strength, end_auto_merge, end_pseudo};
use super::identity;
use super::index_apart::{Apart, apart};
use super::index_txn::{IndexTxn, Settings};
use super::integrate::{MERGE_WORDING, adopt_stored, adopt_working_file};
use super::kept_trees;
use super::lfs_conflict;
use super::proved_trees::Stamp;
use super::refs::HeadState;
use super::sparse_move::{Border, Conflicts};
use super::staging::ConversionNames;
use super::stand::{Held, Stand};
use super::takeover::{self, Stored, Taken};
use super::tree_paths::TreePaths;
use super::worktree_guard::{self, MoveRequest};
use super::worktree_writer::{self, GITLINK};
use crate::Git;
use crate::cancel::Cancel;
use crate::errors::{GitError, git_error, unsupported_error};
use crate::lfs::bring::{self, Round};
use crate::lfs::store::Reading;
use crate::model::RepositoryLocation;
use crate::object_id::Format;
use crate::progress::Progress;
use crate::ref_store::{Pseudo, pseudo_bytes, pseudo_is_set, set_pseudo};
use crate::repository::require_worktree;
use crate::write_guard::WriteKind;
use anyhow::Result;
use git2::{Index, IndexEntry, IndexTime, ObjectType, Oid, Repository};
use std::cell::OnceCell;
use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;

const LINK: u32 = 0o120000;

/// The paths a refused move names, each with the words of Git's plumbing for it (`reset --merge`'s
/// `Untracked working tree file ... would be overwritten by merge.`, `Updating ... would lose untracked files in it`
/// or `Entry ... not uptodate. Cannot merge.`), as `(path, line)`.
fn blockers(error: &anyhow::Error) -> Vec<(String, String)> {
    let mut lines: Vec<(String, String)> = Vec::new();
    let mut kind = 0;
    for line in error.to_string().lines() {
        if line.starts_with("error: ") {
            kind = if line.contains("untracked working tree files would be overwritten") {
                1
            } else if line.contains("directories would lose untracked files") {
                2
            } else {
                0
            };
        } else if let Some(path) = line.strip_prefix('\t') {
            let said = match kind {
                1 => format!("error: Untracked working tree file '{path}' would be overwritten by merge."),
                2 => format!("error: Updating '{path}' would lose untracked files in it"),
                _ => not_up_to_date(path),
            };
            lines.push((path.to_string(), said));
        }
    }
    lines
}

fn not_up_to_date(path: &str) -> String {
    format!("error: Entry '{path}' not uptodate. Cannot merge.")
}

/// `error` with a sentence after Git's words that says what to do, when they are those of a refused [`go_back`].
pub(super) fn with_advice(error: anyhow::Error) -> anyhow::Error {
    let Some(git) = error.downcast_ref::<GitError>() else { return error };
    let between = |start: &str, end: &str| {
        git.message.lines().find_map(|line| Some(line.strip_prefix(start)?.strip_suffix(end)?.to_string()))
    };
    let advice = if let Some(path) = between("error: Entry '", "' not uptodate. Cannot merge.") {
        format!(
            "{path} was changed after it was merged or staged, and going back would lose that change. Copy what you \
             want to keep to another place, stage {path}, and try again."
        )
    } else if let Some(path) = between("error: Untracked working tree file '", "' would be overwritten by merge.") {
        format!("{path} is not tracked, and it is where a file comes back. Move or rename it, and try again.")
    } else if let Some(path) = between("error: Updating '", "' would lose untracked files in it") {
        format!(
            "{path} is a folder where a file comes back, and it holds files that are not tracked. Move or rename it, \
             and try again."
        )
    } else {
        return error;
    };
    git_error(format!("{}\n{advice}", git.message.trim_end()), git.exit_code)
}

/// Whether what is at `path` in the working folder is of the kind `mode` says: a file, executable or not, or a link.
/// What the folder cannot hold (`core.fileMode` or `core.symlinks` is off) is not asked.
fn is_of_mode(settings: Settings, workdir: &Path, path: &str, mode: u32) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(workdir.join(path)) else { return false };
    if mode == LINK && settings.symlinks {
        return meta.file_type().is_symlink();
    }
    #[cfg(unix)]
    if meta.is_file() && mode != LINK && settings.filemode {
        use std::os::unix::fs::PermissionsExt;
        return (mode & 0o100 != 0) == (meta.permissions().mode() & 0o100 != 0);
    }
    meta.is_file()
}

/// The submodules that `changes` takes away while their folder holds something. Git takes the entry out of the index,
/// cannot remove the folder, warns, and goes on; the folder with its work stays.
fn submodules_left(workdir: &Path, changes: &[Change]) -> Vec<String> {
    let is_left = |change: &&Change| {
        let folder = workdir.join(&change.path);
        change.old.is_some_and(|(_, mode)| mode == GITLINK)
            && change.new.is_none()
            && is_folder(&folder)
            && std::fs::read_dir(&folder).map_or(true, |mut entries| entries.next().is_some())
    };
    changes.iter().filter(is_left).map(|change| change.path.clone()).collect()
}

fn is_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// A path of the index as text; one that is none is refused by name.
fn text_of(bytes: &[u8], operation: &str) -> Result<String> {
    std::str::from_utf8(bytes).map(str::to_string).map_err(|_| {
        let it = match operation {
            SKIP_PICK => "skip it",
            LOSE_PICK => "abort or skip it",
            _ => "abort it",
        };
        unsupported_error(
            operation,
            format!(
                "the name of '{}' is not UTF-8 text. Nothing was changed. You can {it} with Git in a terminal",
                bytes.escape_ascii()
            ),
        )
    })
}

/// [`text_of`] for a path that is `staged`. A file that somebody staged beside the merge or the pick gets another way out: Git
/// would delete it without a word.
fn staged_text_of(repo: &Repository, path: &[u8], staged: Leaf, operation: &str) -> Result<String> {
    let at = |name: &str| {
        let tree = repo.revparse_single(name).and_then(|object| object.peel_to_tree());
        tree.and_then(|tree| TreePaths::of(repo, tree.id())?.get(path)).ok()
    };
    text_of(path, operation).map_err(|error| {
        // (without `AUTO_MERGE` nothing says what the merge or the pick left: what the other side has is taken for it. Beside it that
        // side says nothing: it has no file that only this one ever had, and that somebody deleted)
        let left = at("AUTO_MERGE").map_or_else(|| vec![at("MERGE_HEAD"), at("CHERRY_PICK_HEAD")], |left| vec![Some(left)]);
        if at("HEAD") == Some(staged) || left.contains(&Some(staged)) {
            return error;
        }
        let again = match operation {
            SKIP_PICK => "skip it again",
            LOSE_PICK => "try again",
            _ => "abort again",
        };
        unsupported_error(
            operation,
            format!(
                "another program staged '{}', whose name is not UTF-8 text. Nothing was changed. Unstage it in that program, \
                 for example with `git restore --staged`, and {again}",
                path.escape_ascii()
            ),
        )
    })
}

/// A path in conflict.
pub(super) struct Unmerged {
    path: String,
    /// The commit of a submodule that is one of its versions.
    commit: Option<Oid>,
    /// Not only the base has a file there.
    is_on_a_side: bool,
}

/// The unmerged paths of the index, sorted.
fn unmerged_paths(index: &Index, operation: &str) -> Result<Vec<Unmerged>> {
    let mut found: Vec<Unmerged> = Vec::new();
    let mut views = index.views().map_err(|e| super::fatal(&e))?;
    for entry in views.iter() {
        let stage = (entry.flags() >> 12) & 3;
        if stage == 0 {
            continue;
        }
        let commit = (entry.mode() == GITLINK).then_some(entry.id());
        let is_on_a_side = stage >= 2 && commit.is_none();
        // (the stages of a path follow each other)
        match found.last_mut().filter(|last| last.path.as_bytes() == entry.path()) {
            Some(last) => {
                last.commit = last.commit.or(commit);
                last.is_on_a_side |= is_on_a_side;
            }
            None => found.push(Unmerged { path: text_of(entry.path(), operation)?, commit, is_on_a_side }),
        }
    }
    Ok(found)
}

/// Whether an attribute file is in conflict. The rules are then those of the index as it was found.
fn has_attribute_file(unmerged: &[Unmerged]) -> bool {
    unmerged.iter().any(|one| one.path == ".gitattributes" || one.path.ends_with("/.gitattributes"))
}

/// The index as the move is to see it: an unmerged path is an ordinary entry holding what the working folder has (the
/// person's half-done resolution included), so the target's version replaces it, or it goes when the target has none.
/// A submodule in conflict whose folder is there is at the target's commit, whatever is checked out in it: Git does not
/// look into it. `target` is the commit.
///
/// The answer: the files whose content was stored here as it is, for the proof of the move.
fn settle(
    txn: &mut IndexTxn,
    workdir: &Path,
    unmerged: &[Unmerged],
    target: Oid,
    names: Option<&ConversionNames>,
    reading: &Reading,
) -> Result<Option<Taken>> {
    // Whose files Git LFS has is for the attributes to say, as with Git. (Where they are in conflict themselves, or can't be
    // read, the versions of a file say it.)
    let names_to_ask = names.filter(|_| !has_attribute_file(unmerged));
    let view = IndexView::new(&txn.repo, &txn.index);
    let may_be_large =
        |one: &Unmerged| names_to_ask.is_none_or(|names| names.is_large(MERGE, &one.path, &view).unwrap_or(true));
    let may_be_large: Vec<bool> = unmerged.iter().map(may_be_large).collect();
    super::marks::mark("fine: asked who is large");
    let locked = takeover::Locked::at(txn.lock_path(), workdir);
    let taken = names_to_ask.map(|names| {
        let files = unmerged.iter().zip(&may_be_large).filter(|(one, is_large)| !**is_large && one.commit.is_none());
        let mut left = left_in_progress(&txn.repo, &on_a_side(unmerged).collect::<Vec<_>>());
    super::marks::mark("fine: tree of the merge");
        let paths = files.map(|(Unmerged { path, .. }, _)| {
            (path.as_str(), left.as_mut().and_then(|tree| version_in(tree, path)).map(|(id, _)| id))
        });
        takeover::store(&txn.repo, &txn.index, workdir, names, MERGE, paths, reading.cancel()).under(locked)
    });
    reading.check()?;
    let stored_at = |path: &str| taken.as_ref().and_then(|taken| taken.get(path));
    let stored: Vec<_> = unmerged.iter().filter_map(|one| Some((one.path.as_str(), stored_at(&one.path)?))).collect();
    let is_adopted = !has_other_above(unmerged, &stored) && adopt_stored(txn, &stored);
    super::marks::mark("fine: taken into the index");
    for (Unmerged { path, commit, .. }, may_be_large) in unmerged.iter().zip(may_be_large) {
        let stored = stored_at(path);
        if is_adopted && stored.is_some() {
            continue;
        }
        adopt_working_file(txn, workdir, path, may_be_large, stored, names, reading)?;
        if let Some(commit) = commit
            && is_folder(&workdir.join(path))
        {
            let tree = txn.repo.find_commit(target).and_then(|target| target.tree()).map_err(|e| super::fatal(&e))?;
            let goal = tree.get_path(Path::new(path)).ok().filter(|entry| entry.filemode() as u32 == GITLINK);
            let id = goal.map_or(*commit, |entry| entry.id());
            txn.index.add(&submodule_entry(path, id)).map_err(|e| super::fatal(&e))?;
        }
    }
    Ok(taken)
}

/// Whether something else in conflict has the name of a folder that one of the `stored` files is in, as a submodule can: of a file
/// and a folder of one name the one that is entered last stays in the index, so they are entered in the order of the paths.
fn has_other_above(unmerged: &[Unmerged], stored: &[(&str, &Stored)]) -> bool {
    if unmerged.len() == stored.len() {
        return false;
    }
    let files: HashSet<&str> = stored.iter().map(|(path, _)| *path).collect();
    let others = unmerged.iter().map(|one| one.path.as_str()).filter(|path| !files.contains(path));
    // (more is alike than for an index in which capitals count, and then the files are entered one by one)
    let others: HashSet<String> = others.map(str::to_ascii_lowercase).collect();
    stored
        .iter()
        .any(|(path, _)| path.match_indices('/').any(|(at, _)| others.contains(&path[..at].to_ascii_lowercase())))
}

fn submodule_entry(path: &str, id: Oid) -> IndexEntry {
    let never = IndexTime::new(0, 0);
    IndexEntry {
        ctime: never,
        mtime: never,
        dev: 0,
        ino: 0,
        mode: GITLINK,
        uid: 0,
        gid: 0,
        file_size: 0,
        id,
        flags: 0,
        flags_extended: 0,
        path: path.as_bytes().to_vec(),
    }
}

/// Where to go back to, and in whose words.
pub(super) struct GoBack<'a> {
    pub git: &'a Git,
    pub location: &'a RepositoryLocation,
    /// In the words of a refusal: "can't ... yet".
    pub operation: &'a str,
    /// What Git calls the target in its messages.
    pub label: &'a str,
    pub target: Oid,
    /// The tree that is asked about the files in conflict while it is asked whether it may go on.
    pub left: Option<Oid>,
    pub progress: Option<&'a dyn Fn(Progress)>,
    pub cancel: &'a Cancel,
    pub round: Round<'a>,
}

/// What the commit that is gone back to and the index as it was found do not have alike, or why that cannot be told: this is said
/// where the answer is needed, after what is asked first.
type Comparison = std::result::Result<Vec<Apart>, git2::Error>;

/// What is known under the index lock when a [`go_back`] asks whether it may go on.
pub(crate) struct Known<'a> {
    found: &'a Comparison,
    unmerged: &'a [Unmerged],
    /// What tells the index file as it was found.
    file: Option<Stamp>,
    /// The index in which each file in conflict is what `git add` makes of it.
    settled: &'a Index,
    pub cancel: &'a Cancel,
}

impl Known<'_> {
    /// Whether the checkout with the Git folder `git_dir` stands as in `seen`. Who cancels it gets any answer.
    pub(crate) fn is_as(&self, seen: &Stand, git_dir: &Path) -> bool {
        let in_conflict = self.unmerged.iter().map(|one| one.path.as_bytes());
        seen.is_there_locked(git_dir, self.file.as_ref(), in_conflict, self.cancel)
    }
}

fn versions_in(found: &[Apart]) -> usize {
    found.iter().map(|apart| apart.versions).sum()
}

/// What [`go_back`] did.
pub(super) struct WentBack {
    /// Whether the index was written.
    pub rewritten: bool,
    /// The files that were left as they are, each in a sentence for the person.
    pub notices: Vec<String>,
}

/// The files and the index of `git reset --merge <target>`: the index is the target's, and the files of the paths it
/// differed on go back to the target's. An unmerged path does whatever its working file holds, a staged one only if the
/// working file is still what the index has, otherwise Git refuses before it writes anything, and so does this. A file
/// that an earlier try, stopped before it saved the index, already brought to the target is done (Git refuses there).
/// Unstaged changes stay, and so does what a submodule's folder holds.
///
/// One run of [`bring::rounds`]: large files that are not here are asked for before anything changes, and get their pointers
/// when they can't be had.
///
/// `allowed` is asked under the index lock before anything changes. The index file is still as it was found, with the conflicts
/// ([`super::index_on_disk`]); that of `repo` is edited already.
pub(super) fn go_back(
    how: &GoBack<'_>,
    repo: &Rc<Repository>,
    allowed: &dyn Fn(&Known<'_>) -> Result<()>,
) -> Result<WentBack> {
    let refused = |said: String| {
        git_error(format!("{said}\nfatal: Could not reset index file to revision '{}'.", how.label), 128)
    };
    let _keeping = kept_trees::keep(repo);
    let mut txn = IndexTxn::begin_in(repo, how.operation, None)?;
    failpoint("abort:locked").map_err(|e| fatal_io("nothing was changed", &e))?;
    let workdir = txn.repo.workdir().map(Path::to_path_buf).unwrap_or_default();
    let unmerged = unmerged_paths(&txn.index, how.operation)?;
    let reading = Reading::that_ends_a_conflict(how.cancel);
    super::marks::mark("fine: paths in conflict");
    let compared = |txn: &mut IndexTxn| -> Comparison {
        let target = txn.repo.find_commit(how.target)?.tree_id();
        if let Some(left) = how.left {
            read_folders_ahead(&txn.repo, &[target, left], &unmerged, txn.index.len(), how.cancel);
        }
        txn.apart_from(target)
    };
    let (mut found, entries) = (compared(&mut txn), txn.index.len());
    super::marks::mark("fine: compared with HEAD");
    // What the files in conflict hold is stored, and flushed once, before the first of them is replaced: nothing names it, and
    // it is all that is left of a resolution that was begun.
    let batch = super::flush::batch(&txn.repo);
    let names = ConversionNames::new(how.git, &txn.repo, how.operation).ok();
    super::marks::mark("fine: conversion settings");
    let taken = settle(&mut txn, &workdir, &unmerged, how.target, names.as_ref(), &reading)?;
    failpoint("abort:between").map_err(|e| fatal_io("nothing was changed", &e))?;
    // Only now, with the files taken over: a file that is saved from here on is not what was taken over, which the proof below
    // refuses.
    let file = txn.stamp();
    allowed(&Known { found: &found, unmerged: &unmerged, file, settled: &txn.index, cancel: how.cancel })?;
    let settled = unmerged.iter().filter(|one| exact_entry(&txn.index, &one.path).is_some()).count();
    // (an entry can take others with it: a file where the index has a folder)
    if found.as_ref().is_ok_and(|found| entries - versions_in(found) + settled != txn.index.len()) {
        found = compared(&mut txn);
    }
    let mut changes = Vec::new();
    for Apart { path, tree, index, versions } in found.map_err(|e| super::fatal(&e))? {
        let path = staged_text_of(&txn.repo, &path, index, how.operation)?;
        let old =
            if versions == 0 { index } else { exact_entry(&txn.index, &path).map(|entry| (entry.id, entry.mode)) };
        if old != tree {
            changes.push(Change { path, old, new: tree });
        }
    }
    // such a submodule is only taken out of the index: a path that is settled and has no file there is just that
    let left = submodules_left(&workdir, &changes);
    super::marks::mark("fine: changes and submodules");
    if !left.is_empty() {
        changes.retain(|change| !left.contains(&change.path));
        left.iter().try_for_each(|path| adopt_working_file(&mut txn, &workdir, path, true, None, None, &reading))?;
    }
    batch.finish()?;
    super::marks::mark("fine: flushed");

    failpoint("abort:settled").map_err(|e| fatal_io("nothing was changed", &e))?;

    // What Git refuses first: a staged path whose working file is not what the index has. A file that is not there is
    // accepted, as by Git, and a submodule may be at any commit: Git does not look.
    let in_conflict: HashSet<&str> = unmerged.iter().map(|one| one.path.as_str()).collect();
    let staged = changes.iter().filter(|change| !in_conflict.contains(change.path.as_str()));
    let staged: Vec<&str> = staged.map(|change| change.path.as_str()).collect();
    let mut dirty: Vec<String> = Vec::new();
    if !staged.is_empty() {
        let mut options = git2::DiffOptions::new();
        options.disable_pathspec_match(true);
        for path in &staged {
            options.pathspec(path).map_err(|e| super::fatal(&e))?;
        }
        let diff =
            txn.repo.diff_index_to_workdir(Some(&txn.index), Some(&mut options)).map_err(|e| super::fatal(&e))?;
        for delta in diff.deltas() {
            if delta.status() != git2::Delta::Deleted
                && delta.old_file().mode() != git2::FileMode::Commit
                && let Some(path) = delta.new_file().path_bytes()
            {
                let path = text_of(path, how.operation)?;
                // (libgit2 compares the content of a Git LFS file with its pointer)
                if lfs_conflict::is_content_of(&txn.repo, &workdir.join(&path), delta.old_file().id(), &reading) {
                    continue;
                }
                dirty.push(path);
            }
        }
    }
    let request = MoveRequest {
        git: how.git,
        location: how.location,
        operation: how.operation,
        wording: MERGE_WORDING,
        changes: &changes,
        reading,
    };
    // The proof takes a changed file as done when an earlier try recorded that it wrote it and it holds the target's
    // bytes. It does not look at what kind of file it is, so that is asked here. A proof that ends before it judged the
    // files says nothing about them.
    // (the files that were in conflict stay on the disk, outside the patterns too)
    let conflicts = Conflicts::at(unmerged.iter().map(|one| one.path.as_bytes()));
    let border = Border::plan(&txn, &changes, &conflicts, how.operation)?;
    let from = bring::From { commit: how.target, reference: None, remote: bring::Remote::AsSet, stays: bring::NOTHING };
    let proof = match bring::listed_or_pointers(&request.reading, &from, how.round, || {
        worktree_guard::prove_move_of_taken(&request, &txn.repo, &txn.index, border.as_ref(), taken.as_ref())
    }) {
        // (it says nothing about the files in the way: the next run does)
        Err(lacks) if bring::ends_with_a_list(&lacks) => return Err(lacks),
        proof => proof,
    };
    how.cancel.check()?;
    let mut blocking = proof.as_ref().err().map(blockers).unwrap_or_default();
    let judged = proof.is_ok() || !blocking.is_empty();
    let is_done = |path: &String| {
        let goal = changes.iter().find(|change| change.path == *path).and_then(|change| change.new);
        judged
            && !blocking.iter().any(|(blocked, _)| blocked == path)
            && goal.is_some_and(|(_, mode)| is_of_mode(txn.settings, &workdir, path, mode))
    };
    let changed: Vec<(String, String)> =
        dirty.iter().filter(|path| !is_done(path)).map(|path| (path.clone(), not_up_to_date(path))).collect();
    blocking.extend(changed);
    // Git stops at the first path in path order that blocks, whatever the reason, and names only that one
    if let Some((_, said)) = blocking.into_iter().min() {
        return Err(refused(said));
    }
    let token = proof?;
    how.cancel.check()?;

    let can_cancel = token.can_cancel();
    let files_done = |done: usize, total: usize| {
        if let Some(report) = how.progress {
            report(Progress {
                phase: "Updating files".to_string(),
                percent: (total > 0).then(|| (done * 100 / total) as i32),
                completed: Some(done as i64),
                total: Some(total as i64),
                can_cancel,
                is_remote: false,
                detail: None,
            });
        }
    };
    let report = how.progress.map(|_| &files_done as &dyn Fn(usize, usize));
    let applied = match txn.move_files(token, report) {
        Ok(applied) => applied,
        Err(stopped) if stopped.changed => {
            let error = super::partial_error(
                how.operation,
                format!(
                    "Some files were written, but the branch and the saved index were not changed. Cause: {}. Fix \
                     that and try again.",
                    stopped.cause
                ),
            );
            return Err(with_notices(error, &request.reading.kept()));
        }
        Err(stopped) => {
            return Err(stopped.unchanged(git_error(format!("fatal: {}; no file was changed", stopped.cause), 128)));
        }
    };
    // the files the write made are up to date, as Git marks them (a converted one keeps its size); the others that are
    // racily clean are compared by the attributes that are there now, as Git does when it writes the index
    txn.mark_fresh(applied.written.iter().cloned());
    if let Some(border) = &border {
        border.settle(&mut txn).map_err(|error| {
            let error = super::partial_error(
                how.operation,
                format!("The files were written, but the index could not be changed ({}). Try again.", error.message()),
            );
            with_notices(error, &request.reading.notices())
        })?;
    }
    let git_dir = txn.repo.path().to_path_buf();
    let compared = super::staging::smudge_racy_entries(&mut txn, how.git, how.operation);
    let rewritten = compared.and_then(|()| txn.commit_if_changed()).map_err(|error| {
        let error = super::partial_error(
            how.operation,
            format!("The files were written, but the index could not be saved ({}). Try again.", error.message()),
        );
        with_notices(error, &request.reading.notices())
    })?;
    worktree_writer::forget_record(&git_dir);
    let mut notices = applied.notices;
    notices.extend(request.reading.notices());
    notices.extend(left.iter().map(|path| format!("{path} was left in place: it is a submodule, and it holds files")));
    Ok(WentBack { rewritten, notices })
}

// ----------------------------------------------------------------------------------------------- the abort of a merge

const MERGE: &str = "abort the merge";

/// `AUTO_MERGE` and `MERGE_HEAD` are written one right after the other (Git and this engine differ in which comes first).
/// Further apart than this, `AUTO_MERGE` is not taken as this merge's.
const WRITTEN_TOGETHER: std::time::Duration = std::time::Duration::from_secs(10);

fn fatal_io(what: &str, error: &std::io::Error) -> anyhow::Error {
    git_error(format!("fatal: {what}: {error}"), 128)
}

fn must_be_merging(git_dir: &Path) -> Result<()> {
    match std::fs::symlink_metadata(git_dir.join("MERGE_HEAD")) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(git_error("fatal: There is no merge to abort (MERGE_HEAD missing).", 128))
        }
        Err(error) => Err(fatal_io("could not read MERGE_HEAD", &error)),
    }
}

/// The commit an abort goes back to.
fn commit_of(state: &HeadState) -> Result<Oid> {
    match state {
        HeadState::Branch { target: Some(id), .. } | HeadState::Detached(id) => Ok(*id),
        HeadState::Branch { target: None, .. } => {
            Err(unsupported_error(MERGE.to_string(), "the branch has no commit yet; nothing was changed"))
        }
    }
}

/// The id of the tree in `AUTO_MERGE`, when it was written together with `head` (`MERGE_HEAD`, `CHERRY_PICK_HEAD`).
pub(super) fn tree_left(repo: &Repository, head: &str) -> Option<Oid> {
    let git_dir = repo.path();
    let written = |name: &str| std::fs::metadata(git_dir.join(name)).and_then(|meta| meta.modified()).ok();
    let (merge, tree) = (written(head)?, written("AUTO_MERGE")?);
    let apart = merge.duration_since(tree).unwrap_or_else(|earlier| earlier.duration());
    if apart > WRITTEN_TOGETHER {
        return None;
    }
    let bytes = pseudo_bytes(git_dir, Pseudo::AutoMerge).ok()?;
    Format::of(repo).ok()?.parse(std::str::from_utf8(&bytes).ok()?.trim()).ok()
}

/// The tree of what this merge or pick (`head`: `MERGE_HEAD`, `CHERRY_PICK_HEAD`) left in the working folder (`AUTO_MERGE`,
/// conflict markers included). `None` when it cannot be read or is not from this one: written at another time, or without a
/// file that is in conflict. `on_a_side`: the paths in conflict where not only the base has a file.
fn left_by_merge<'r, 'p>(
    repo: &'r Repository,
    mut on_a_side: impl Iterator<Item = &'p [u8]>,
    head: &str,
) -> Option<TreePaths<'r>> {
    let mut tree = TreePaths::of(repo, tree_left(repo, head)?).ok()?;
    // (a path that only the base has was moved or removed by both sides: nothing was left for it)
    let missing =
        on_a_side.any(|path| crate::paths::from_bytes(path).is_none() || !matches!(tree.get(path), Ok(Some(_))));
    (!missing).then_some(tree)
}

/// Reads what `trees` have in the folders of the files in conflict, where that can be very many names (a tree each on its own
/// thread, [`kept_trees::read_ahead`]), or where the folders are many ([`kept_trees::read_many_ahead`]). `files`: how many the
/// index has.
fn read_folders_ahead(repo: &Repository, trees: &[Oid], unmerged: &[Unmerged], files: usize, cancel: &Cancel) {
    let mut folders: Vec<&str> =
        unmerged.iter().map(|one| one.path.rsplit_once('/').map_or("", |(folder, _)| folder)).collect();
    folders.sort_unstable();
    folders.dedup();
    let are_many = folders.len() >= MANY_FOLDERS;
    if !are_many && (files < MANY_FILES || folders.len() > FEW_FOLDERS) {
        return;
    }
    let mut found: Vec<Oid> = Vec::new();
    for tree in trees {
        if folders.first() == Some(&"") {
            found.push(*tree);
        }
        let mut below = folders.iter().filter(|folder| !folder.is_empty()).peekable();
        if below.peek().is_some()
            && let Ok(mut paths) = TreePaths::of(repo, *tree)
        {
            found.extend(below.filter_map(|folder| version_in(&mut paths, folder)).map(|(id, _)| id));
        }
    }
    if are_many {
        kept_trees::read_many_ahead(repo, found, || cancel.is_cancelled());
    } else {
        kept_trees::read_ahead(repo, &found);
    }
}

/// Fewer names make no tree that is worth a thread.
const MANY_FILES: usize = 20_000;
/// Of more folders none is asked about: hardly one of them is that great.
const FEW_FOLDERS: usize = 4;
/// Fewer folders are not worth a second thread, whatever is in them.
const MANY_FOLDERS: usize = 16;

fn on_a_side(unmerged: &[Unmerged]) -> impl Iterator<Item = &[u8]> {
    unmerged.iter().filter(|one| one.is_on_a_side).map(|one| one.path.as_bytes())
}

/// What the merge or the pick in progress wrote into the file `path`, which is in conflict in `index`.
pub(super) fn left_in_file(repo: &Repository, index: &Index, path: &str) -> Option<Oid> {
    let mut views = index.views().ok()?;
    let is_on_a_side = |entry: &git2::IndexEntryView<'_>| (entry.flags() >> 12) & 3 >= 2 && entry.mode() != GITLINK;
    let paths: Vec<&[u8]> = views.iter().filter(is_on_a_side).map(|entry| entry.path()).collect();
    version_in(&mut left_in_progress(repo, &paths)?, path).map(|(id, _)| id)
}

/// [`left_by_merge`] for whichever of the two is in progress.
fn left_in_progress<'r>(repo: &'r Repository, on_a_side: &[&[u8]]) -> Option<TreePaths<'r>> {
    let mut heads = ["MERGE_HEAD", "CHERRY_PICK_HEAD"].into_iter();
    heads.find_map(|head| left_by_merge(repo, on_a_side.iter().copied(), head))
}

type Version = (Oid, u32);

fn version_in(tree: &mut TreePaths<'_>, path: &str) -> Option<Version> {
    tree.get(path).ok().flatten()
}

/// Compares files with versions of them, as `git add` would read them.
struct Files<'a> {
    git: &'a Git,
    repo: &'a Repository,
    index: &'a Index,
    settings: Settings,
    workdir: &'a Path,
    operation: &'a str,
    /// Read for the first file that needs it. `None`: the attributes cannot be read, and only a file with the very bytes of a
    /// version is that version.
    names: OnceCell<Option<ConversionNames>>,
    /// The index in which each file in conflict is what `git add` makes of it, when there is one. Such a file is not read again,
    /// nor looked at when it is one of the versions: who saves it from then on has another file than the one that was taken over,
    /// which the proof of the move refuses.
    settled: Option<&'a Index>,
    /// What was read already: a file that is in it is not read again to ask whether it has the very bytes of a version.
    read: Option<&'a Held<'a>>,
}

impl<'a> Files<'a> {
    fn new(git: &'a Git, repo: &'a Repository, index: &'a Index, workdir: &'a Path, operation: &'a str) -> Files<'a> {
        let settings = Settings::read(repo);
        Files { git, repo, index, settings, workdir, operation, names: OnceCell::new(), settled: None, read: None }
    }

    fn holds(&self, path: &str, (id, mode): Version) -> bool {
        if !is_of_mode(self.settings, self.workdir, path, mode) {
            return false;
        }
        if self.settled.and_then(|index| exact_entry(index, path)).is_some_and(|entry| entry.id == id) {
            return true;
        }
        let ids = Format::of_id(id);
        let file = self.workdir.join(path);
        if let Ok(target) = std::fs::read_link(&file) {
            let bytes = crate::paths::name_bytes(target.as_os_str());
            return bytes.and_then(|bytes| ids.hash(ObjectType::Blob, &bytes).ok()) == Some(id);
        }
        let bytes = || ids.hash_file(ObjectType::Blob, &file).ok();
        self.read.and_then(|read| read.id(path)).or_else(bytes) == Some(id)
            || lfs_conflict::is_content_of(self.repo, &file, id, &Reading::new(&Cancel::new()))
            || self.converted(path, &file, id).is_some_and(|found| found == id)
    }

    /// Of the paths in conflict, those whose file is neither what the merge or the pick `left` there nor what `head` has.
    fn edited_in_conflict(
        &self,
        unmerged: &[Unmerged],
        mut left: Option<&mut TreePaths<'_>>,
        head: &mut dyn FnMut(&str) -> Option<Version>,
    ) -> Result<Vec<String>> {
        let mut is_edited = |path: &String| {
            let known = [left.as_deref_mut().and_then(|tree| version_in(tree, path)), head(path)];
            let settled = self.settled.and_then(|index| exact_entry(index, path)).map(|entry| (entry.id, entry.mode));
            if settled.is_some() && known.contains(&settled) {
                return false;
            }
            // (the folder of a submodule is not touched, and a folder where a file was stops the abort)
            let there = std::fs::symlink_metadata(self.workdir.join(path)).is_ok_and(|meta| !meta.is_dir());
            there && !known.into_iter().flatten().any(|version| self.holds(path, version))
        };
        Ok(unmerged.iter().map(|one| &one.path).filter(|path| is_edited(path)).cloned().collect())
    }

    fn converted(&self, path: &str, file: &Path, version: Oid) -> Option<Oid> {
        let names =
            self.names.get_or_init(|| ConversionNames::new(self.git, self.repo, self.operation).ok()).as_ref()?;
        let plan = names.plan(self.operation, path, &IndexView::new(self.repo, self.index)).ok()?;
        let converter = names.converter(self.operation).ok()?.without_safecrlf();
        // (line ends that the version itself has stay, as `git add` keeps those that the index has)
        let mut known =
            || self.repo.find_blob(version).map(|blob| Some(blob.content().to_vec())).map_err(|e| e.to_string());
        let content = converter.to_git(plan, path, crate::plain_file::read(file).ok()?, &mut known).ok()?;
        Format::of_id(version).hash(ObjectType::Blob, &content).ok()
    }
}

/// The paths whose content is nowhere else once the merge is aborted, sorted.
///
/// - A file in conflict that is neither what the merge left nor what HEAD has: somebody worked on it.
/// - A staged file that is neither what the merge staged nor what HEAD has: a resolution, or something of the person's.
///
/// A file that was deleted, on the disk or in the index, is no loss, and a submodule's folder is not touched. When it cannot
/// be told what the merge left ([`left_by_merge`]), every file that is not HEAD's counts.
///
/// `unmerged` are the paths in conflict, `found` is what HEAD and the index do not have alike. `index`: where the attributes are
/// read that are not in the folder.
fn lost_with_merge(
    git: &Git,
    repo: &Repository,
    index: &Index,
    settled: Option<&Index>,
    read: Option<&Held>,
    unmerged: &[Unmerged],
    found: &[Apart],
) -> Result<Vec<String>> {
    let workdir = repo.workdir().map(Path::to_path_buf).unwrap_or_default();
    let mut left = left_by_merge(repo, on_a_side(unmerged), "MERGE_HEAD");
    let files = Files { settled, read, ..Files::new(git, repo, index, &workdir, MERGE) };
    let head = |path: &str| {
        let at = found.binary_search_by(|apart| apart.path.as_slice().cmp(path.as_bytes()));
        at.ok().and_then(|at| found[at].tree)
    };
    let mut lost = files.edited_in_conflict(unmerged, left.as_mut(), &mut { head })?;
    lost.extend(staged_lost(repo, found, left.as_mut(), MERGE)?);
    lost.sort();
    lost.dedup();
    Ok(lost)
}

/// The staged files that are neither HEAD's nor what the merge or the pick `left`. No submodules. A path in conflict counts only in
/// a damaged index, where it has an ordinary entry as well.
fn staged_lost(
    repo: &Repository,
    found: &[Apart],
    mut left: Option<&mut TreePaths<'_>>,
    operation: &str,
) -> Result<Vec<String>> {
    let mut lost = Vec::new();
    for Apart { path, index, .. } in found.iter().filter(|apart| apart.index != apart.tree) {
        let Some(staged) = index.filter(|(_, mode)| *mode != GITLINK) else { continue };
        let path = staged_text_of(repo, path, Some(staged), operation)?;
        if left.as_deref_mut().and_then(|tree| version_in(tree, &path)) != Some(staged) {
            lost.push(path);
        }
    }
    Ok(lost)
}

/// What HEAD and `index`, which belongs to no transaction, do not have alike.
fn apart_from_head(repo: &Repository, index: &mut Index) -> Result<Vec<Apart>> {
    let head = commit_of(&HeadState::read(repo)?)?;
    let found = super::index_tree::forget_if_wrong(repo, index)
        .and_then(|()| repo.find_commit(head))
        .and_then(|head| apart(repo, index, head.tree_id()));
    found.map_err(|e| super::fatal(&e))
}

/// The files in conflict that Skip and Abort of the cherry-pick in progress throw away although somebody worked on them, in
/// the order of the index: as with a merge ([`lost_with_merge`]). `held`: what was read of them, now if not before.
pub(super) fn edited_lost_with_pick(
    git: &Git,
    repo: &Repository,
    index: &Index,
    held: &mut Held,
) -> Result<Vec<String>> {
    let workdir = repo.workdir().map(Path::to_path_buf).unwrap_or_default();
    let mut head = repo
        .find_commit(commit_of(&HeadState::read(repo)?)?)
        .and_then(|commit| TreePaths::of(repo, commit.tree_id()))
        .map_err(|e| super::fatal(&e))?;
    let unmerged = unmerged_paths(index, LOSE_PICK)?;
    held.read(repo, unmerged.iter().map(|one| one.path.as_bytes()));
    let files = Files { read: Some(held), ..Files::new(git, repo, index, &workdir, LOSE_PICK) };
    let mut left = left_by_merge(repo, on_a_side(&unmerged), "CHERRY_PICK_HEAD");
    files.edited_in_conflict(&unmerged, left.as_mut(), &mut |path| version_in(&mut head, path))
}

/// The staged files that Skip and Abort of the cherry-pick in progress throw away, sorted: those that are not HEAD's, but for
/// the files in conflict and what the stopped pick staged itself, which its commit still has. A pick that commits nothing has
/// no such record (`CHERRY_PICK_HEAD`): there each staged file counts, also those of the commits picked before.
pub(super) fn staged_lost_with_pick(repo: &Repository, index: &mut Index) -> Result<Vec<String>> {
    let found = apart_from_head(repo, index)?;
    let mut left = left_by_merge(repo, on_a_side(&unmerged_paths(index, LOSE_PICK)?), "CHERRY_PICK_HEAD");
    staged_lost(repo, &found, left.as_mut(), LOSE_PICK)
}

pub(super) const ABORT_PICK: &str = "abort the cherry-pick";
pub(crate) const SKIP_PICK: &str = "skip this commit";
/// Asked before either of them.
pub(super) const LOSE_PICK: &str = "abort or skip the cherry-pick";

const AUTOSTASH: &str = "MERGE_AUTOSTASH";

/// The stash that the merge made of the changes that were there before it (`--autostash`), if it made one.
fn autostash(repo: &Repository) -> Result<Option<Oid>> {
    let bytes = match std::fs::read(repo.path().join(AUTOSTASH)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(fatal_io(&format!("could not read {AUTOSTASH}"), &error)),
    };
    let ids = super::format_of(repo)?;
    let id = std::str::from_utf8(&bytes).ok().and_then(|text| ids.parse(text.trim()).ok());
    let stash = id.filter(|id| repo.find_commit(*id).is_ok_and(|commit| (2..=3).contains(&commit.parent_count())));
    match stash {
        Some(id) => Ok(Some(id)),
        None => Err(unsupported_error(
            MERGE.to_string(),
            format!(
                "{AUTOSTASH}, which keeps your changes from before the merge, does not name a stash that can be read; \
                 nothing was changed"
            ),
        )),
    }
}

/// The changes that a merge has put aside come back after a commit, whatever commit it is, as with Git: `git merge --squash
/// --autostash` leaves no merge in progress. Not between the commits of a cherry-pick, where Git brings them back too: the next
/// commit would find changed files. The sentence for the person.
pub(super) fn bring_back(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    hooks: &mut HookSet,
    cancel: &Cancel,
) -> Option<String> {
    let stash = match autostash(repo) {
        Ok(stash) => stash?,
        Err(_) => {
            return Some(format!(
                "{AUTOSTASH}, which keeps changes that were put aside, could not be read: they are not back."
            ));
        }
    };
    if repo.path().join("sequencer").exists()
        || !matches!(pseudo_is_set(repo.path(), Pseudo::CherryPickHead), Ok(false))
    {
        return Some("Your changes that were put aside come back when the cherry-pick is over.".to_string());
    }
    Some(put_back(git, location, repo, stash, hooks, cancel))
}

/// Puts the changes that were put aside back, or, when something is in their way, into the stash list. `MERGE_AUTOSTASH`
/// goes only after one of the two. The sentence for the person.
fn put_back(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    stash: Oid,
    hooks: &mut HookSet,
    cancel: &Cancel,
) -> String {
    let file = repo.path().join(AUTOSTASH);
    // (a late Cancel is for a hook that hangs, not for the changes)
    let never = Cancel::new();
    let cancel = if hooks.is_active("reference-transaction") { cancel } else { &never };
    let applied = failpoint("abort-merge:autostash").map_err(anyhow::Error::from).and_then(|()| {
        crate::native_stash_apply::apply_commit(
            git,
            location,
            &stash.to_string(),
            false,
            crate::native_stash_apply::OnConflict::Refuse,
            None,
            cancel,
            Round::ONLY,
        )
    });
    let cause = match applied {
        Ok(_) => {
            let removed = failpoint("abort-merge:autostash-file").and_then(|()| std::fs::remove_file(&file));
            let was_staged =
                repo.find_commit(stash).and_then(|work| Ok(work.parent(0)?.tree_id() != work.parent(1)?.tree_id()));
            let mut said = "Your changes that were put aside are back.".to_string();
            if was_staged.unwrap_or(false) {
                said.push_str(" Stage again what you had staged.");
            }
            if removed.is_err() {
                said.push_str(" A copy of them stays in the repository and goes to the stash list later.");
            }
            return said;
        }
        Err(error) => error.to_string().lines().map(str::trim).collect::<Vec<_>>().join(" "),
    };
    // as `git stash store`, and the file goes only when the entry is in the list
    super::branches::leave_branch_state(git, repo, hooks, cancel);
    if file.exists() {
        format!(
            "Your changes that were put aside could not be put back, nor added to the stash list. They are in the \
             stash commit {stash}. {cause}"
        )
    } else {
        format!(
            "Your changes that were put aside could not be put back. They are safe in the stash list as \
             \"autostash\". {cause}"
        )
    }
}

/// `ORIG_HEAD` as `git reset` writes it: announced with what it held.
pub(super) fn reset_orig_head(
    git_dir: &Path,
    to: Oid,
    ids: Format,
    hooks: &mut HookSet,
    cancel: &Cancel,
) -> Result<()> {
    let old = pseudo_bytes(git_dir, Pseudo::OrigHead).ok();
    let old = old.and_then(|bytes| ids.parse(std::str::from_utf8(bytes.trim_ascii()).ok()?).ok());
    RefTransaction::new(super::commit::transaction_line(ids, old, Some(to), "ORIG_HEAD"))
        .around(hooks, cancel, || set_pseudo(git_dir, Pseudo::OrigHead, to))
}

/// `git merge --abort`, under the repository's write lock. `confirmed`: the paths the person agreed to lose
/// ([`Git::count_lost_with_merge`]). The sentences for the person.
///
/// Git takes the stash of `--autostash` out of `MERGE_AUTOSTASH` first, so a reset it then refuses loses sight of it. Here it
/// stays until its changes are back or in the stash list. That comes after `MERGE_HEAD` is gone: an abort that is
/// repeated would take the new files that the stash brought back for the merge's.
fn abort_merge(
    git: &Git,
    location: &RepositoryLocation,
    confirmed: &[String],
    seen: Option<&MergeToAbort>,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
    round: Round<'_>,
) -> Result<Vec<String>> {
    cancel.check()?;
    let repo = super::open_for_write(git, location, MERGE)?;
    super::interrupted_merge::before_write(&repo, MERGE)?;
    must_be_merging(repo.path())?;
    let state = HeadState::read(&repo)?;
    let (head, on_branch) = (commit_of(&state)?, matches!(state, HeadState::Branch { .. }));
    let mut hooks = HookSet::locate(git, &repo, MERGE)?;
    hooks.ensure_runnable(MERGE, &["post-index-change", "reference-transaction"])?;
    let ids = super::format_of(&repo)?;
    let stash = autostash(&repo)?;
    let who =
        identity::reflog_committer(git, &crate::config_value::as_they_are(&repo).map_err(|e| super::fatal(&e))?, None)?;
    let head_lock = HeadLock::take(&repo, MERGE)?;
    head_lock.verify(&state)?;

    super::state_files_free(repo.path(), MERGE, &["ORIG_HEAD"])?;
    let left = tree_left(&repo, "MERGE_HEAD");
    let how = GoBack { git, location, operation: MERGE, label: "HEAD", target: head, left, progress, cancel, round };
    let went = go_back(&how, &repo, &|known| {
        let is_another = seen.is_some_and(|seen| !seen.is_there(repo.path(), known));
    super::marks::mark("fine: state compared");
        cancel.check()?;
        if is_another {
            return Err(git_error(
                "error: the merge in progress is not as it was when it was shown. Nothing was changed; look at the files \
                 and abort the merge again.",
                1,
            ));
        }
        let as_found = has_attribute_file(known.unmerged).then(|| super::index_on_disk(&repo)).transpose()?;
        let (index, settled) = (as_found.as_ref().unwrap_or(known.settled), Some(known.settled));
        let found = known.found.as_ref().map_err(super::fatal)?;
        let mut more = lost_with_merge(git, &repo, index, settled, None, known.unmerged, found)?;
    super::marks::mark("fine: asked what is lost");
        more.retain(|path| !confirmed.contains(path));
        if more.is_empty() {
            return Ok(());
        }
        Err(git_error(
            format!(
                "error: more would be lost than you confirmed: {}. Nothing was changed; look at the files and abort the \
                 merge again.",
                more.join(", ")
            ),
            1,
        ))
    })?;

    // the files and the index are HEAD's: what fails from here on is finished by another abort, until MERGE_HEAD goes
    let unfinished = |cause: &dyn std::fmt::Display| {
        let error = super::partial_error(
            MERGE,
            format!(
                "The files are as they were before the merge, but it still shows as in progress ({cause}). Abort it \
                 again to finish."
            ),
        );
        with_notices(error, &went.notices)
    };
    failpoint("abort-merge:orig-head").map_err(|e| unfinished(&e))?;
    reset_orig_head(repo.path(), head, ids, &mut hooks, cancel).map_err(|e| unfinished(&super::why(&e)))?;
    failpoint("abort-merge:reflog").map_err(|e| unfinished(&e))?;
    if on_branch {
        // (Git writes no line for a detached HEAD that stays where it is)
        head_lock.append_log(&LogEntry { old: head, new: head, who: &who, message: "reset: moving to HEAD" });
    }
    drop(head_lock);
    if went.rewritten {
        let _ = hooks.run("post-index-change", &["1".into(), "0".into()], None, &[], Strength::Reports, &Cancel::new());
    }
    failpoint("abort-merge:state").map_err(|e| unfinished(&e))?;
    if matches!(pseudo_is_set(repo.path(), Pseudo::CherryPickHead), Ok(true)) {
        end_pseudo(repo.path(), Pseudo::CherryPickHead, ids, &mut hooks, cancel)
            .map_err(|e| unfinished(&super::why(&e)))?;
    }
    let left = end_auto_merge(repo.path(), ids, &mut hooks, cancel);
    for name in [
        "MERGE_RR",
        "MERGE_LABELS",
        "MERGE_MSG",
        "MERGE_MODE",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "SQUASH_MSG",
        "MERGE_HEAD",
    ] {
        if name == "MERGE_HEAD" {
            failpoint("abort-merge:merge-head").map_err(|e| unfinished(&e))?;
        }
        match std::fs::remove_file(repo.path().join(name)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(unfinished(&format!("{name} could not be removed: {error}")));
            }
            _ => {}
        }
    }
    let mut notices = went.notices.clone();
    notices.extend(left);
    if let Some(stash) = stash {
        notices.push(put_back(git, location, &repo, stash, &mut hooks, cancel));
    }
    Ok(notices)
}

/// A merge in progress as it was shown before it is aborted ([`Git::merge_to_abort`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeToAbort {
    /// The paths that are lost for good.
    pub lost: Vec<String>,
    stand: Stand,
    merge_heads: Vec<u8>,
}

impl MergeToAbort {
    fn is_there(&self, git_dir: &Path, known: &Known<'_>) -> bool {
        known.is_as(&self.stand, git_dir) && merge_heads_of(git_dir) == self.merge_heads
    }
}

fn merge_heads_of(git_dir: &Path) -> Vec<u8> {
    std::fs::read(git_dir.join("MERGE_HEAD")).unwrap_or_default()
}

impl Git {
    /// What aborting the merge in progress would lose for good: the paths of the files whose resolution, or whose staged
    /// change, is neither what the merge made nor what HEAD has. To be shown before [`Git::abort_merge`], and handed to it.
    /// An error when no merge is in progress, and when it cannot be told.
    pub fn count_lost_with_merge(&self, location: &RepositoryLocation) -> Result<Vec<String>> {
        self.count_lost_having(location, &Held::new(&Cancel::new()))
    }

    fn count_lost_having(&self, location: &RepositoryLocation, held: &Held) -> Result<Vec<String>> {
        let repo = super::open_for_write(self, location, MERGE)?;
        must_be_merging(repo.path())?;
        let _keeping = kept_trees::keep(&repo);
        let mut index = repo.read_index().map_err(|e| super::fatal(&e))?;
        let found = apart_from_head(&repo, &mut index)?;
        lost_with_merge(self, &repo, &index, None, Some(held), &unmerged_paths(&index, MERGE)?, &found)
    }

    /// `git merge --abort`: the files and the index go back to HEAD, and the changes that `--autostash` put aside come back.
    /// Changes that are not staged and that the merge did not touch stay. `confirmed` are the paths the person agreed to
    /// lose ([`Git::count_lost_with_merge`]): it refuses, with nothing changed, when there are others by
    /// now. The answer is what the person should know afterwards.
    pub fn abort_merge(
        &self,
        location: &RepositoryLocation,
        confirmed: &[String],
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        self.in_write_lock_with_large_files(location, WriteKind::AbortMerge, cancel, progress, |round| {
            require_worktree(location)?;
            abort_merge(self, location, confirmed, None, progress, cancel, round).map_err(with_advice)
        })
    }

    /// The merge in progress as a person is asked about it: what aborting it would lose ([`Git::count_lost_with_merge`]),
    /// with what tells it from another merge. For [`Git::abort_merge_as_seen`].
    pub fn merge_to_abort(&self, location: &RepositoryLocation) -> Result<MergeToAbort> {
        // (before the count: what changes in between is then not what was seen)
        //
        // The count reads the index a second time, and has to: it asks the repository's own index, which is sorted without regard to
        // capitals where the file system has none (`core.ignorecase`). The digest goes by the order of the entries, and under the lock
        // it is made in the order of the file. Made of the count's index it would be another one where a name has capitals, and
        // the abort would be refused.
        let (never, git_directory) = (Cancel::new(), &location.git_directory);
        let mut held = Held::new(&never);
        let (stand, merge_heads) = (Stand::read_with(git_directory, &mut held), merge_heads_of(git_directory));
        Ok(MergeToAbort { lost: self.count_lost_having(location, &held)?, stand, merge_heads })
    }

    /// [`Git::abort_merge`] for a person who agreed to lose `seen.lost`: refused, with nothing changed, when HEAD, the
    /// branch, the merge, what is staged or a file in conflict is not what it was then. The same merge begun again, with
    /// another resolution of the same file, is not taken back.
    pub fn abort_merge_as_seen(
        &self,
        location: &RepositoryLocation,
        seen: &MergeToAbort,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        self.in_write_lock_with_large_files(location, WriteKind::AbortMerge, cancel, progress, |round| {
            require_worktree(location)?;
            abort_merge(self, location, &seen.lost, Some(seen), progress, cancel, round).map_err(with_advice)
        })
    }
}
