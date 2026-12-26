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
use crate::file_mode;
use crate::lfs::bring;
use crate::model::{ConflictSide, RepositoryLocation};
use crate::native_patch::attributes::ReadOrder;
use crate::native_patch::convert::{Converter, Stopped};
use crate::native_write::checkout_guards::Change;
use crate::native_write::config_text::with_notices;
use crate::native_write::guards::{self, FilterCheck, IndexView};
use crate::native_write::index_txn::IndexTxn;
use crate::native_write::lfs_conflict;
use crate::native_write::lock_file;
use crate::native_write::worktree_guard::{MoveRequest, Wording, prove_move_with};
use crate::native_write::worktree_writer;
use crate::native_write::{self, failpoint, partial_error};
use crate::object_id::Format;
use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use git2::{Index, IndexEntry, Oid};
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
    drop(repo);
    let mut txn = IndexTxn::begin(&workdir, OP)?;
    let conflict = match txn.index.conflict_get(Path::new(path)) {
        Ok(conflict) => conflict,
        Err(_) => return Err(git_error(format!("{path} has no conflict to resolve."), -1)),
    };
    refuse_other_capitals(&txn, path)?;
    let others = others_than(&txn.index, path);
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
    let of_lfs = lfs_conflict::has_only_pointers(&txn.repo, &txn.index, path);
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
    // the index as it is now, conflicts and all: what Git reads the attributes and the "ours" copy from
    let conflicted = ids.open_index(txn.index_path()).map_err(|e| native_write::fatal(&e))?;
    let reader = native_write::open_for_write(git, location, OP)?;
    let cleaner = Cleaner::new(git, &reader, &conflicted, path)?;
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
                txn.stage_stored(path, id, &meta).map_err(|e| native_write::fatal(&e))?;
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
    is_the_only_edit(&txn.index, &others, path, has_entry).map_err(nothing_changed)?;
    let target = chosen.as_ref().map(|e| (e.id, e.mode));
    let moves =
        if current == target { Vec::new() } else { vec![Change { path: path.to_string(), old: current, new: target }] };
    let opened = git.open(&workdir)?;
    let request = MoveRequest { git, location: &opened, operation: OP, wording: WORDING, changes: &moves, reading };
    // (the server is that of the branch the person is on)
    let head = txn.repo.head().and_then(|head| head.peel_to_commit()).map_or_else(|_| ids.zero(), |head| head.id());
    let from = bring::From { commit: head, reference: None, remote: None, stays: bring::NOTHING };
    let mut token = bring::listed_or_pointers(&request.reading, &from, round, || {
        prove_move_with(&request, &txn.repo, &scratch, Some(&cleaner.view()), None)
    })?;
    step("conflict:proved")?;
    round.last_look(cancel, &mut token)?;

    step("conflict:files")?;
    let applied = match worktree_writer::apply(token, &mut scratch) {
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
                "{} could not be replaced and was left as it is; the path is still conflicted. Close what holds it \
                 and choose again.",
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
                    txn.stage_stored(path, id, &meta).map_err(|e| e.message().to_string())?;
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
                lfs_conflict::is_content_of(&reader, &on_disk, entry.id, &reading)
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
fn refuse_other_capitals(txn: &IndexTxn, path: &str) -> Result<()> {
    if !txn.settings.ignorecase {
        return Ok(());
    }
    let is_other = |other: &[u8]| other.eq_ignore_ascii_case(path.as_bytes()) && other != path.as_bytes();
    let Some(other) = txn.index.iter().map(|entry| entry.path).find(|other| is_other(other)) else { return Ok(()) };
    let other = String::from_utf8_lossy(&other).into_owned();
    Err(unsupported_error(
        OP,
        format!(
            "the names '{path}' and '{other}' differ only in capitals, and this repository is set to ignore capitals \
             (core.ignorecase), so it is not certain which of the two files is meant. Nothing was changed. You can edit the \
             file until it is right, and then stage it"
        ),
    ))
}

/// An entry as the proof compares it: its path, stage, object and mode.
type Seen = (Vec<u8>, u16, Oid, u32);

/// Every entry of `index` but those of `path`.
fn others_than(index: &Index, path: &str) -> Vec<Seen> {
    let others = index.iter().filter(|entry| entry.path != path.as_bytes());
    let mut others: Vec<Seen> =
        others.map(|entry| (entry.path, (entry.flags >> 12) & 3, entry.id, entry.mode)).collect();
    // (the order of an index depends on `core.ignorecase`)
    others.sort_unstable();
    others
}

/// Whether nothing was edited in `index` but `path`, which has one plain entry now, or none.
fn is_the_only_edit(index: &Index, others: &[Seen], path: &str, has_entry: bool) -> std::result::Result<(), String> {
    let own = index.iter().filter(|entry| entry.path == path.as_bytes());
    let stages: Vec<u16> = own.map(|entry| (entry.flags >> 12) & 3).collect();
    if stages != vec![0; usize::from(has_entry)] || others_than(index, path) != others {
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
    conflicted: &'a Index,
    converter: Converter,
    check: FilterCheck,
    /// The same with the working copy of the path taken read as absent, where that path is a `.gitattributes`: the copy
    /// that is about to be replaced then does not set the rules it is read by itself, the index's copy does.
    before_checkout: Option<FilterCheck>,
}

impl<'a> Cleaner<'a> {
    fn new(git: &Git, repo: &'a git2::Repository, conflicted: &'a Index, taken: &str) -> Result<Cleaner<'a>> {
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
    fn view(&self) -> IndexView<'_> {
        IndexView::new(self.repo, self.conflicted)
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

    fn blob_by(&self, check: &FilterCheck, path: &str, bytes: Vec<u8>) -> Result<Oid> {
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
            let Some(entry) =
                self.conflicted.get_path(Path::new(path), 0).or_else(|| self.conflicted.get_path(Path::new(path), 2))
            else {
                return Ok(None);
            };
            if entry.mode & 0o170000 != 0o100000 {
                return Ok(None);
            }
            self.repo.find_blob(entry.id).map(|blob| Some(blob.content().to_vec())).map_err(|e| e.message().to_string())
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
