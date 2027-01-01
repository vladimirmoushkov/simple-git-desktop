//! "Take ours" and "Take theirs" for one conflicted path without a Git program: what `git checkout --ours|--theirs --
//! <path>` followed by `git add -A -- <path>` does. The working file becomes that side's version (through the
//! checkout's conversion rules), and the path's three conflict entries become one ordinary entry. A side that deleted
//! the path (it has no entry for it) makes the working file go and the path leave the index.
//!
//! The working file is not overwritten by this module. It is *replaced* through the proof of a move and the writer, like
//! every other overwrite: the file that is there now (the markers Git left, or what the person made of them) is
//! recorded in a private copy of the index as the path's current content, and the move from that to the chosen side is
//! proved and written. So a file that another program changes between the proof and the write is left as it is and
//! named, never overwritten. What the person had in the file is theirs to give up by choosing a side; it stays in the
//! object database (as a loose blob) until Git collects garbage.
//!
//! The private copy also lets the proof ignore *other* conflicted paths: the proof refuses a whole index with
//! unmerged entries, and a merge with several conflicts is resolved one path at a time.
//!
//! The edit of the index is made in memory before anything is changed, and compared: one entry for the path or none, and
//! every other entry as it was. It is compared once more before the index is written; if it is not right then, the file is
//! put back. A path that has another one beside it that differs only in capitals is refused where `core.ignorecase` is set.
//!
//! The order, and what each stop leaves: the proof (nothing changed); the file (a stop before it changes nothing; the
//! writer's own record covers a stop in it); the index (a stop after the file is written leaves the path conflicted with
//! the chosen content on disk: asking again finishes, and finds the file already as the proof wants it).

use crate::Git;
use crate::cancel::Cancel;
use crate::errors::{git_error, unsupported_error};
use crate::file_mode;
use crate::lfs::bring;
use crate::model::{ConflictSide, RepositoryLocation};
use crate::native_patch::attributes::ReadOrder;
use crate::native_patch::convert::{Converter, Stopped};
use crate::native_write::checkout_guards::Change;
use crate::native_write::config_text::with_notices;
use crate::native_write::guards::{self, FilterCheck, IndexView, PickedView};
use crate::native_write::index_txn::IndexTxn;
use crate::native_write::lfs_conflict;
use crate::native_write::lock_file;
use crate::native_write::staging::ConversionNames;
use crate::native_write::worktree_guard::{MoveRequest, Wording, prove_move_with};
use crate::native_write::worktree_writer;
use crate::native_write::{self, failpoint, partial_error};
use crate::object_id::Format;
use anyhow::Result;
use git2::{Index, IndexEntry, IndexEntryView, Oid};
use std::collections::HashMap;
use std::path::Path;

const OP: &str = "resolve a conflict";
const WORDING: Wording = Wording {
    verb: "checkout",
    keep_advice: "",
    move_advice: "",
    during: "the conflict was being resolved",
    working_file_attributes_first: true,
    ..Wording::SWITCH
};
const GITLINK: u32 = 0o160000;

fn nothing_changed(cause: impl std::fmt::Display) -> anyhow::Error {
    git_error(format!("fatal: {cause}; nothing was changed"), 128)
}

fn step(name: &str) -> Result<()> {
    failpoint(name).map_err(nothing_changed)
}

/// One run of [`bring::rounds`]: resolves `path` with `side`'s version and stages it, under the repository's write lock (taken by the caller). The
/// sentences for the person.
pub(crate) fn take(
    git: &Git,
    location: &RepositoryLocation,
    path: &str,
    side: ConflictSide,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<Vec<String>> {
    cancel.check()?;
    let repo = native_write::open_for_write(git, location, OP)?;
    native_write::interrupted_merge::before_write(&repo, OP)?;
    let workdir = native_write::resolved_folder(location.worktree_path.as_deref().expect("checked by open_for_write"));
    // (what is behind a link is not this file: `git add --sparse` refuses it too)
    if crate::native_write::sparse_move::is_on(&repo, OP)?
        && let Some(link) = crate::native_write::leading_link::leading_link(&workdir, path)
    {
        return Err(unsupported_error(
            OP,
            format!("the link '{link}' stands in the place of a folder above {path}; nothing was changed"),
        ));
    }
    let mut txn = IndexTxn::begin_in(&repo, OP, None)?;
    let conflict = match txn.index.conflict_get(Path::new(path)) {
        Ok(conflict) => conflict,
        Err(_) => return Err(git_error(format!("{path} has no conflict to resolve."), -1)),
    };
    let (others, conflicted) =
        look_beside(&txn.index, path, txn.settings.ignorecase).map_err(|e| native_write::fatal(&e))?;
    refuse_other_capitals(&others, path)?;
    // the entry `git add` takes the mode of a file from when the platform cannot say (`core.filemode`,
    // `core.symlinks`): stage 2, else 1, else 3 (a conflicted path has no stage 0)
    let reference_mode =
        conflict.our.as_ref().or(conflict.ancestor.as_ref()).or(conflict.their.as_ref()).map(|e| e.mode);
    // the side's entry: stage 2 for ours, 3 for theirs; None when that side deleted the path
    let chosen: Option<IndexEntry> = if side == ConflictSide::Ours { conflict.our } else { conflict.their };
    if let Some(entry) = &chosen
        && entry.mode == GITLINK
    {
        return Err(unsupported_error(
            OP,
            format!("{path} is a submodule, whose files are not written by this engine; nothing was changed"),
        ));
    }

    // a path with a clean filter is refused by name before anything changes: `git add` would run the filter
    // (Git LFS is done here: every version is a pointer, and the entry that comes is one of them)
    let is_large = || -> Result<bool> {
        let names = ConversionNames::new(git, &txn.repo, OP)?;
        names.is_large(OP, path, &IndexView::new(&txn.repo, &txn.index))
    };
    // (a text can look like a pointer; where the attributes can't be read, the refusal below says so)
    let of_lfs = lfs_conflict::has_only_pointers(&txn.repo, &txn.index, path) && is_large().unwrap_or(true);
    if of_lfs && txn.repo.config().is_ok_and(|config| crate::lfs::settings::foreign(&config).is_none()) {
        native_write::guards::refuse_filtered_staging_but_lfs(git, &txn.repo, &txn.index, OP, &[path])?;
    } else {
        native_write::guards::refuse_filtered_staging(git, &txn.repo, &txn.index, OP, &[path])?;
    }
    let reading = crate::lfs::store::Reading::that_ends_a_conflict(cancel);
    // a private copy of the index in which the path holds what is on the disk now (and no other path is conflicted),
    // so that the proof sees a path whose file is what the index says and the move is the choice of a side
    let ids = Format::of(&txn.repo).map_err(|e| native_write::fatal(&e))?;
    let mut scratch = ids.open_index(txn.index_path()).map_err(|e| native_write::fatal(&e))?;
    let cleaner = Cleaner::new(git, &repo, &conflicted, path)?;
    let paths: Vec<Vec<u8>> = scratch
        .conflicts()
        .map_err(|e| native_write::fatal(&e))?
        .filter_map(|c| c.ok())
        .filter_map(|c| c.our.or(c.their).or(c.ancestor).map(|e| e.path))
        .collect();
    for other in paths {
        // (its bytes: a name need not be UTF-8 text)
        let name = crate::paths::from_bytes(&other).ok_or_else(|| {
            let shown = String::from_utf8_lossy(&other).into_owned();
            unsupported_error(OP, format!("{shown} is not a name a file can have here; nothing was changed"))
        })?;
        scratch.conflict_remove(&name).map_err(|e| native_write::fatal(&e))?;
        // the other paths keep a plain entry of their own, so that they stay tracked for the proof
        if let Some(theirs) = conflict_any(&txn.index, &name) {
            let _ = scratch.add(&theirs);
        }
    }
    let on_disk = workdir.join(path);
    let present = std::fs::symlink_metadata(&on_disk);
    let rights = present.as_ref().ok().map(std::fs::Metadata::permissions);
    let on_disk_is_missing = present.as_ref().is_err_and(crate::not_there::is_missing);
    let mut current: Option<(Oid, u32)> = None;
    // the file as it is now, to put it back
    let mut kept: Option<Vec<u8>> = None;
    match present {
        Ok(meta) if meta.is_dir() => {
            return Err(unsupported_error(
                OP,
                format!("{path} is a folder on the disk, which this engine does not replace; nothing was changed"),
            ));
        }
        Ok(meta) if crate::native_ignore::is_special(&meta.file_type()) => {
            return Err(unsupported_error(
                OP,
                format!(
                    "{path} is a pipe, a socket or a device on the disk, which this engine does not replace; nothing was \
                     changed"
                ),
            ));
        }
        Ok(meta) => {
            // the file as it is now, as `git add` would record it (the transaction's index has the repository's
            // rules; it is only edited in memory and is written only at the end): the bytes cleaned by what the
            // conflicted index says (the Cleaner), never hashed by libgit2's `add_path`, which reads stage 0 only and
            // made `core.safecrlf=true` refuse a file the Cleaner converts
            if meta.is_file() {
                let id = if of_lfs {
                    let known = lfs_conflict::Known::of(&txn.repo, &txn.index, path);
                    let id = lfs_conflict::taken_over(&txn.repo, &on_disk, path, &known, &reading);
                    cancel.check()?;
                    id.map_err(nothing_changed)?
                } else {
                    let bytes = crate::plain_file::read(&on_disk).map_err(nothing_changed)?;
                    kept = Some(bytes.clone());
                    cleaner.blob_before_checkout(path, bytes)?
                };
                txn.stage_stored(path, id.into(), &meta).map_err(|e| native_write::fatal(&e))?;
            } else {
                txn.index.add_path(Path::new(path)).map_err(|e| native_write::fatal(&e))?;
            }
            if let Some(entry) = txn.index.get_path(Path::new(path), 0) {
                current = Some((entry.id, entry.mode));
                let _ = scratch.remove_path(Path::new(path));
                scratch.add(&entry).map_err(|e| native_write::fatal(&e))?;
            }
        }
        Err(error) if crate::not_there::is_missing(&error) => {
            let _ = scratch.remove_path(Path::new(path));
            // (the edit that is made at the end, for the proof below)
            txn.index.conflict_remove(Path::new(path)).map_err(|e| native_write::fatal(&e))?;
            if let Some(entry) = &chosen {
                txn.index.add(&plain(entry)).map_err(|e| native_write::fatal(&e))?;
            }
        }
        Err(error) => return Err(nothing_changed(format!("{path} could not be looked at ({error})"))),
    }
    // the index is edited in memory only: an edit that would not be right stops here, before anything is changed
    let has_entry = current.is_some() || on_disk_is_missing && chosen.is_some();
    #[cfg(test)]
    tests::edited("before the file", &mut txn.index);
    is_the_only_edit(&txn.index, &others, path, has_entry).map_err(nothing_changed)?;
    let target = chosen.as_ref().map(|e| (e.id, e.mode));
    let moves =
        if current == target { Vec::new() } else { vec![Change { path: path.to_string(), old: current, new: target }] };
    let opened = git.open(&workdir)?;
    let request = MoveRequest { git, location: &opened, operation: OP, wording: WORDING, changes: &moves, reading };
    // (the server is that of the branch the person is on)
    let head = txn.repo.head().and_then(|head| head.peel_to_commit()).map_or_else(|_| ids.zero(), |head| head.id());
    let from = bring::From { commit: head, reference: None, remote: bring::Remote::AsSet, stays: bring::NOTHING };
    let mut token = bring::listed_or_pointers(&request.reading, &from, round, || {
        prove_move_with(&request, &txn.repo, &scratch, Some(&cleaner.view()), None)
    })?;
    step("conflict:proved")?;
    round.last_look(cancel, &mut token)?;

    step("conflict:files")?;
    let applied = match worktree_writer::apply(token, &txn.repo, &mut scratch) {
        Ok(applied) => applied,
        Err(stopped) if stopped.changed => {
            let error = partial_error(
                OP,
                format!(
                    "{}. The file may already hold the chosen version; the path is still conflicted. Choose again to \
                     finish.",
                    stopped.cause
                ),
            );
            return Err(with_notices(error, &request.reading.kept()));
        }
        Err(stopped) => return Err(stopped.unchanged(nothing_changed(&stopped.cause))),
    };
    if !applied.notices.is_empty() {
        let error = partial_error(
            OP,
            format!(
                "The file could not be replaced: {}. The path is still conflicted. Close what holds it and choose again.",
                applied.notices.join("; ")
            ),
        );
        return Err(with_notices(error, &request.reading.kept()));
    }

    // the index: one entry for the path (the writer's, with the file's stat), or none when the side deleted it
    let mut is_wrong = false;
    let saved = failpoint("conflict:index").map_err(|e| e.to_string()).and_then(|()| {
        // (the conflict is gone since the look at the file, and the entry that stands there keeps the path's own spelling)
        if chosen.is_none() {
            let _ = txn.index.remove_path(Path::new(path));
        } else {
            // `git add` of the file `git checkout` wrote: the cleaned bytes (line endings, attributes, read from the
            // conflicted index as Git reads them) stored through the Cleaner, and the entry made with the file's own
            // stat data and the mode the configuration keeps. libgit2's `add_path` never looks at the file: it would
            // hash the bytes by the rules of stage 0, and `core.safecrlf=true` stopped a take on a file the Cleaner
            // converts fine.
            match std::fs::symlink_metadata(workdir.join(path)) {
                Ok(meta) if meta.is_file() => {
                    let id = if of_lfs {
                        // (the files are written: too late for a Cancel)
                        let reading = crate::lfs::store::Reading::new(&Cancel::new());
                        let text = lfs_conflict::cleaned(&workdir.join(path), &reading).map_err(|e| e.to_string())?;
                        txn.repo.blob(&text).map_err(|e| e.message().to_string())?
                    } else {
                        let bytes = crate::plain_file::read(&workdir.join(path)).map_err(|e| e.to_string())?;
                        cleaner.blob(path, bytes).map_err(|e| format!("{e:#}"))?
                    };
                    txn.stage_stored(path, id.into(), &meta).map_err(|e| e.message().to_string())?;
                }
                _ => txn.stage(path).map_err(|e| e.message().to_string())?,
            }
            if let Some(mut entry) = txn.index.get_path(Path::new(path), 0) {
                let wanted = file_mode::staged(txn.settings, reference_mode, entry.mode);
                if wanted != entry.mode {
                    entry.mode = wanted;
                    txn.index.add(&entry).map_err(|e| e.message().to_string())?;
                }
            } else {
                return Err("the file was written but the index has no entry for it".to_string());
            }
        }
        // Neither of Git's two commands refreshes the other entries, but their writes of the index compare the racily clean
        // ones as `git add` reads a file (one with converted line ends keeps its size)
        native_write::staging::smudge_racy_entries(&mut txn, git, OP).map_err(|e| e.message().to_string())?;
        #[cfg(test)]
        tests::edited("before the index", &mut txn.index);
        let right = is_the_only_edit(&txn.index, &others, path, chosen.is_some())
            .and_then(|()| failpoint("conflict:compare").map_err(|e| e.to_string()));
        is_wrong = right.is_err();
        right?;
        txn.commit_if_changed().map(|_| ()).map_err(|e| e.message().to_string())
    });
    if let Err(cause) = saved {
        let is_chosen = || match (&chosen, std::fs::symlink_metadata(&on_disk)) {
            (None, Err(error)) => crate::not_there::is_missing(&error),
            (Some(entry), Ok(meta)) if meta.is_file() && of_lfs => {
                let reading = crate::lfs::store::Reading::new(&Cancel::new());
                lfs_conflict::is_content_of(&repo, &on_disk, entry.id, &reading)
            }
            (Some(entry), Ok(meta)) if meta.is_file() => {
                let bytes = crate::plain_file::read(&on_disk).ok();
                bytes.and_then(|bytes| cleaner.blob(path, bytes).ok()) == Some(entry.id)
            }
            _ => false,
        };
        let holds_it = !moves.is_empty() && is_chosen();
        // (only what was written here goes: not what another program has put there since)
        let is_back = is_wrong
            && holds_it
            && (kept.is_some() || on_disk_is_missing)
            && put_back(&on_disk, kept.as_deref(), rights);
        if moves.is_empty() || is_back {
            return Err(with_notices(nothing_changed(cause), &request.reading.notices()));
        }
        let file = match holds_it {
            true => "The file holds the chosen version",
            false => "The file was replaced, and does not hold just the chosen version now",
        };
        let error = partial_error(
            OP,
            format!(
                "{file}, but the index could not be saved ({cause}); the path is still conflicted. Choose again to finish."
            ),
        );
        return Err(with_notices(error, &request.reading.notices()));
    }
    worktree_writer::forget_record(location.git_directory.as_path());
    Ok(request.reading.notices())
}

/// Refuses a path beside which the index has another one that differs only in capitals, where `core.ignorecase` says that they
/// do not count. Git 2.56.1 puts the chosen version into the entry of the other one there, and the conflict stays.
fn refuse_other_capitals(others: &Others, path: &str) -> Result<()> {
    let Some(other) = &others.respelled else { return Ok(()) };
    let other = String::from_utf8_lossy(other).into_owned();
    Err(unsupported_error(
        OP,
        format!(
            "the names '{path}' and '{other}' differ only in capitals, and this repository is set to ignore capitals \
             (core.ignorecase), so it is not certain which of the two files is meant. Nothing was changed. You can edit the \
             file until it is right, and then stage it"
        ),
    ))
}

/// Every entry of the index but those of the path, one behind the other in the order of the index: the length of the name, the
/// stage and the mode ([`head_of`]), the object, the name. Nothing is sorted: a check goes through the same index in the same
/// way, so another order is a difference too.
struct Others {
    held: Vec<u8>,
    /// The first of them whose name is the path's in other capitals, where these do not count (`core.ignorecase`).
    respelled: Option<Vec<u8>>,
}

/// What the attributes and the line ends of the path are read from besides the files on the disk: the index as it was when the
/// side was asked for, conflicts and all. Of a file in conflict stage 2 counts, as Git reads it.
#[derive(Default)]
struct Conflicted {
    /// Every `.gitattributes` of the index, by its path: object and mode.
    attributes: HashMap<Vec<u8>, (Oid, u32)>,
    /// The path that is taken: the copy of "ours".
    ours: Option<(Oid, u32)>,
}

/// Goes through the index once, for the checks of the edit and for the conversions.
fn look_beside(
    index: &Index,
    path: &str,
    ignores_case: bool,
) -> std::result::Result<(Others, Conflicted), git2::Error> {
    let path = path.as_bytes();
    // (the names of most repositories have room in this; it grows for longer ones)
    let mut others = Others { held: Vec::with_capacity(index.len() * 80), respelled: None };
    let mut conflicted = Conflicted::default();
    for entry in index.views()?.iter() {
        let (name, seen) = (entry.path(), (entry.id(), entry.mode()));
        let counts = matches!(stage_of(&entry), 0 | 2);
        if counts && (name == b".gitattributes" || name.ends_with(b"/.gitattributes")) {
            // (stage 0 stands before stage 2)
            conflicted.attributes.entry(name.to_vec()).or_insert(seen);
        }
        if name == path {
            conflicted.ours = conflicted.ours.or(counts.then_some(seen));
            continue;
        }
        others.held.extend_from_slice(&head_of(&entry));
        others.held.extend_from_slice(seen.0.as_bytes());
        others.held.extend_from_slice(name);
        if ignores_case && others.respelled.is_none() && name.eq_ignore_ascii_case(path) {
            others.respelled = Some(name.to_vec());
        }
    }
    Ok((others, conflicted))
}

fn stage_of(entry: &IndexEntryView<'_>) -> u16 {
    (entry.flags() >> 12) & 3
}

fn head_of(entry: &IndexEntryView<'_>) -> [u8; 10] {
    let mut head = [0; 10];
    head[..4].copy_from_slice(&(entry.path().len() as u32).to_le_bytes());
    head[4..6].copy_from_slice(&stage_of(entry).to_le_bytes());
    head[6..].copy_from_slice(&entry.mode().to_le_bytes());
    head
}

/// Whether nothing was edited in `index` but `path`, which has one plain entry now, or none.
fn is_the_only_edit(index: &Index, others: &Others, path: &str, has_entry: bool) -> std::result::Result<(), String> {
    let mut stages = Vec::new();
    let mut held = others.held.as_slice();
    let mut are_as_held = true;
    for entry in index.views().map_err(|error| error.message().to_string())?.iter() {
        if entry.path() == path.as_bytes() {
            stages.push(stage_of(&entry));
            continue;
        }
        let behind = held
            .strip_prefix(&head_of(&entry))
            .and_then(|held| held.strip_prefix(entry.id().as_bytes()))
            .and_then(|held| held.strip_prefix(entry.path()));
        match behind {
            Some(behind) => held = behind,
            None => {
                are_as_held = false;
                break;
            }
        }
    }
    if !are_as_held || !held.is_empty() || stages != vec![0; usize::from(has_entry)] {
        return Err(format!(
            "the index would not hold what was chosen for {path}, or something else in it would change"
        ));
    }
    Ok(())
}

/// The file at `path` as it was before: `bytes`, or no file.
fn put_back(path: &Path, bytes: Option<&[u8]>, rights: Option<std::fs::Permissions>) -> bool {
    let Some(bytes) = bytes else { return std::fs::remove_file(path).is_ok() };
    // (a deletion can have taken the folder along)
    path.parent().is_none_or(|folder| std::fs::create_dir_all(folder).is_ok())
        && lock_file::write_whole(path, bytes, None).is_ok()
        && rights.is_none_or(|rights| std::fs::set_permissions(path, rights).is_ok())
}

/// What `git add` records for a working file: its bytes through the shared converter (line ends, `ident`), with the
/// attributes and the "index copy that has a CRLF" read as Git reads them, from the conflicted index as it was when the
/// side was asked for (stage 0, else stage 2: the copy of "ours"). libgit2's own `add_path` reads stage 0 only.
struct Cleaner<'a> {
    repo: &'a git2::Repository,
    conflicted: &'a Conflicted,
    converter: Converter,
    check: FilterCheck<'a>,
    /// The same with the working copy of the path taken read as absent, where that path is a `.gitattributes`: the copy
    /// that is about to be replaced then does not set the rules it is read by itself, the index's copy does.
    before_checkout: Option<FilterCheck<'a>>,
}

impl<'a> Cleaner<'a> {
    fn new(git: &Git, repo: &'a git2::Repository, conflicted: &'a Conflicted, taken: &str) -> Result<Cleaner<'a>> {
        let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|e| native_write::fatal(&e))?;
        let converter = Converter::from_config(&config).map_err(|why| unsupported_error(OP.to_string(), why))?;
        let check = FilterCheck::new(git, repo, OP, ReadOrder::FileThenIndex)?;
        let before_checkout = if taken == ".gitattributes" || taken.ends_with("/.gitattributes") {
            Some(FilterCheck::new(git, repo, OP, ReadOrder::FileThenIndex)?.unlinked(vec![taken.to_string()]))
        } else {
            None
        };
        Ok(Cleaner { repo, conflicted, converter, check, before_checkout })
    }

    /// The index as the attribute files are read from it.
    fn view(&self) -> PickedView<'_> {
        PickedView(self.repo, &self.conflicted.attributes)
    }

    /// The blob of `bytes`, the content of the working file `path` after the checkout.
    fn blob(&self, path: &str, bytes: Vec<u8>) -> Result<Oid> {
        self.blob_by(&self.check, path, bytes)
    }

    /// The blob of the working file `path` that the checkout replaces. Where that is a `.gitattributes`, its attributes
    /// are not read from itself (test `a_conflicted_gitattributes_is_written_by_the_index_copy_of_itself`).
    fn blob_before_checkout(&self, path: &str, bytes: Vec<u8>) -> Result<Oid> {
        self.blob_by(self.before_checkout.as_ref().unwrap_or(&self.check), path, bytes)
    }

    fn blob_by(&self, check: &FilterCheck<'_>, path: &str, bytes: Vec<u8>) -> Result<Oid> {
        let resolved = check.resolve(path, &self.view()).map_err(|decline| guards::undecided(OP, &decline))?;
        let plan = match self.converter.plan(&resolved) {
            Ok(plan) => plan,
            // a filter or an encoding applies: Git runs it, and this engine does not
            Err(_) => {
                guards::refuse_named(OP, &[path.to_string()])?;
                return Err(unsupported_error(OP.to_string(), format!("{path} names a filter; nothing was changed")));
            }
        };
        let mut index_copy = || -> std::result::Result<Option<Vec<u8>>, String> {
            let Some((id, mode)) = self.conflicted.ours else { return Ok(None) };
            if mode & 0o170000 != 0o100000 {
                return Ok(None);
            }
            self.repo.find_blob(id).map(|blob| Some(blob.content().to_vec())).map_err(|e| e.message().to_string())
        };
        let converted = self.converter.to_git(plan, path, bytes, &mut index_copy).map_err(|stopped| match stopped {
            Stopped::Safecrlf(text) => git_error(format!("fatal: {text}"), 128),
            Stopped::Cannot(text) => unsupported_error(OP.to_string(), text),
        })?;
        self.repo.blob(&converted).map_err(|e| native_write::fatal(&e))
    }
}

/// Any entry of a conflicted path (ours, else theirs, else the base), as a plain stage-0 entry.
fn conflict_any(index: &Index, path: &Path) -> Option<IndexEntry> {
    let conflict = index.conflict_get(path).ok()?;
    conflict.our.or(conflict.their).or(conflict.ancestor).as_ref().map(plain)
}

/// The entry of a conflict as the one of a path without a conflict.
fn plain(entry: &IndexEntry) -> IndexEntry {
    IndexEntry { path: entry.path.clone(), flags: entry.flags & !0x3000, ..*entry }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;

    type Edit = Box<dyn FnMut(&str, &mut Index)>;

    thread_local! {
        static EDIT: RefCell<Option<Edit>> = const { RefCell::new(None) };
    }

    /// The moment before one of the two checks: a test edits the index in memory there.
    pub(super) fn edited(moment: &str, index: &mut Index) {
        EDIT.with_borrow_mut(|edit| {
            if let Some(edit) = edit {
                edit(moment, index);
            }
        });
    }

    /// The path that is taken, among names that `core.ignorecase` sorts in another way.
    const PATH: &str = "mid/file.txt";
    const OTHERS: [&str; 5] = ["Zoo.txt", "a.txt", "b/c.txt", "mid/other.txt", "z.txt"];
    /// Another path in conflict.
    const LEFT: &str = "left.txt";

    fn entry(path: &str, id: Oid, stage: u16) -> IndexEntry {
        let time = git2::IndexTime::new(1, 0);
        IndexEntry {
            ctime: time,
            mtime: time,
            dev: 0,
            ino: 0,
            mode: 0o100644,
            uid: 0,
            gid: 0,
            file_size: 0,
            id,
            flags: stage << 12,
            flags_extended: 0,
            path: path.as_bytes().to_vec(),
        }
    }

    /// A checkout where [`PATH`] and [`LEFT`] are in conflict.
    fn repository(name: &str, ignores_case: bool) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("sgd-side-{name}-{ignores_case}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let repo = git2::Repository::init(&folder).unwrap();
        let mut config = repo.config().unwrap();
        config.set_bool("core.ignorecase", ignores_case).unwrap();
        config.set_bool("core.autocrlf", false).unwrap();
        let mut index = repo.index().unwrap();
        for path in OTHERS.into_iter().chain([PATH, LEFT]) {
            std::fs::create_dir_all(folder.join(path).parent().unwrap()).unwrap();
            std::fs::write(folder.join(path), path).unwrap();
        }
        for path in OTHERS {
            index.add(&entry(path, repo.blob(path.as_bytes()).unwrap(), 0)).unwrap();
        }
        for path in [PATH, LEFT] {
            for stage in 1..=3 {
                index.add(&entry(path, repo.blob(format!("{path} {stage}").as_bytes()).unwrap(), stage)).unwrap();
            }
        }
        index.write().unwrap();
        folder
    }

    fn take_ours(folder: &Path) -> Result<()> {
        let git = Git::native(Vec::new());
        let location = git.open(folder).unwrap();
        git.take_conflict_side(&location, PATH, ConflictSide::Ours, &Cancel::new())
    }

    /// Every entry of the index file: stage, object, mode and name.
    fn entries(folder: &Path) -> Vec<(u16, Oid, u32, String)> {
        let index = git2::Repository::open(folder).unwrap().index().unwrap();
        let mut views = index.views().unwrap();
        let text = |path: &[u8]| String::from_utf8(path.to_vec()).unwrap();
        views.iter().map(|entry| (stage_of(&entry), entry.id(), entry.mode(), text(entry.path()))).collect()
    }

    /// One edit of the index beside the path that is taken, or of its own entry in the wrong way.
    fn edit(kind: &str, index: &mut Index) {
        let at = |index: &Index, path: &str, stage: i32| index.get_path(Path::new(path), stage).unwrap();
        let another = at(index, "a.txt", 0).id;
        match kind {
            "another object" => {
                let entry = IndexEntry { id: another, ..at(index, "b/c.txt", 0) };
                index.add(&entry).unwrap();
            }
            "another mode" => {
                let entry = IndexEntry { mode: 0o100755, ..at(index, "b/c.txt", 0) };
                index.add(&entry).unwrap();
            }
            "another stage" => {
                let entry = at(index, "b/c.txt", 0);
                index.remove(Path::new("b/c.txt"), 0).unwrap();
                index.add(&IndexEntry { flags: 2 << 12, ..entry }).unwrap();
            }
            "a conflict ended" => index.conflict_remove(Path::new(LEFT)).unwrap(),
            "another name" => {
                let entry = at(index, "b/c.txt", 0);
                index.remove(Path::new("b/c.txt"), 0).unwrap();
                index.add(&IndexEntry { path: b"b/d.txt".to_vec(), ..entry }).unwrap();
            }
            "the path in conflict again" => index.add(&entry(PATH, another, 3)).unwrap(),
            "the path gone" => index.remove(Path::new(PATH), 0).unwrap(),
            _ => {
                let (what, path) = kind.split_once(' ').unwrap();
                match what {
                    "without" => index.remove(Path::new(path), 0).unwrap(),
                    "with" => index.add(&entry(path, another, 0)).unwrap(),
                    _ => panic!("{kind}"),
                }
            }
        }
    }

    const KINDS: [&str; 13] = [
        "another object",
        "another mode",
        "another stage",
        "a conflict ended",
        "another name",
        "the path in conflict again",
        "the path gone",
        // (the first and the last one in either order, and one between)
        "without Zoo.txt",
        "without a.txt",
        "without z.txt",
        "with 0.txt",
        "with mid/more.txt",
        "with zz.txt",
    ];

    /// Whatever else is edited in the index while a side is taken is noticed by the check before the file is written, and by the
    /// one before the index is: nothing is changed then, on the disk and in the index.
    #[test]
    fn any_other_edit_of_the_index_is_noticed_by_both_checks() {
        let name = "native_conflict_side::tests::any_other_edit_of_the_index_is_noticed_by_both_checks";
        crate::network_stage::in_own_process(name, every_edit_is_noticed);
    }

    fn every_edit_is_noticed() {
        let mut missed = Vec::new();
        for ignores_case in [false, true] {
            for moment in ["before the file", "before the index"] {
                for kind in KINDS {
                    let folder = repository("edits", ignores_case);
                    let before = (entries(&folder), std::fs::read(folder.join(PATH)).unwrap());
                    let asked = std::rc::Rc::new(std::cell::Cell::new(0));
                    let count = std::rc::Rc::clone(&asked);
                    EDIT.set(Some(Box::new(move |now, index| {
                        if now == moment {
                            count.set(count.get() + 1);
                            edit(kind, index);
                        }
                    })));
                    let outcome = take_ours(&folder);
                    EDIT.set(None);
                    assert_eq!(asked.get(), 1, "{moment}, {kind}");
                    let said = outcome.err().map(|error| format!("{error:#}")).unwrap_or_default();
                    let after = (entries(&folder), std::fs::read(folder.join(PATH)).unwrap());
                    let is_noticed =
                        said.contains("something else in it would change") && said.contains("nothing was changed");
                    if !is_noticed || after != before {
                        missed.push(format!(
                            "core.ignorecase {ignores_case}, {moment}, {kind}: {said:?}, unchanged: {}",
                            after == before
                        ));
                    }
                    std::fs::remove_dir_all(&folder).unwrap();
                }
            }
        }
        assert!(missed.is_empty(), "{} missed:\n{}", missed.len(), missed.join("\n"));
    }

    /// With nothing edited the side is taken, and every other entry stays, in either order of the index.
    #[test]
    fn a_side_is_taken_with_every_other_entry_as_it_was() {
        let name = "native_conflict_side::tests::a_side_is_taken_with_every_other_entry_as_it_was";
        crate::network_stage::in_own_process(name, every_other_entry_stays);
    }

    fn every_other_entry_stays() {
        for ignores_case in [false, true] {
            let folder = repository("taken", ignores_case);
            let others = |entries: Vec<(u16, Oid, u32, String)>| -> Vec<_> {
                entries.into_iter().filter(|(.., path)| path != PATH).collect()
            };
            let before = entries(&folder);
            take_ours(&folder).unwrap();
            let after = entries(&folder);
            let own: Vec<u16> = after.iter().filter(|(.., path)| path == PATH).map(|(stage, ..)| *stage).collect();
            assert_eq!(own, [0]);
            assert_eq!(others(after), others(before));
            assert_eq!(std::fs::read(folder.join(PATH)).unwrap(), format!("{PATH} 2").as_bytes());
            std::fs::remove_dir_all(&folder).unwrap();
        }
    }

    /// The same entries in another order are a difference.
    #[test]
    fn another_order_of_the_index_is_a_difference() {
        let (one, other) = (repository("order", false), repository("order", true));
        let open = |folder: &Path| git2::Repository::open(folder).unwrap();
        let (one_repo, other_repo) = (open(&one), open(&other));
        let (one_index, other_index) = (one_repo.index().unwrap(), other_repo.index().unwrap());
        let mut names = [entries(&one), entries(&other)];
        assert_ne!(names[0], names[1], "both are in one order");
        names.iter_mut().for_each(|names| names.sort());
        assert_eq!(names[0], names[1]);
        let others = look_beside(&one_index, "none", false).unwrap().0;
        assert_eq!(is_the_only_edit(&one_index, &others, "none", false), Ok(()));
        assert!(is_the_only_edit(&other_index, &others, "none", false).is_err());
        drop((one_index, other_index, one_repo, other_repo));
        std::fs::remove_dir_all(&one).unwrap();
        std::fs::remove_dir_all(&other).unwrap();
    }
}
