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
//! The order, and what each stop leaves: the proof (nothing changed); the file (a stop before it changes nothing; the
//! writer's own record covers a stop in it); the index (a stop after the file is written leaves the path conflicted with
//! the chosen content on disk: asking again finishes, and finds the file already as the proof wants it).

use crate::Git;
use crate::cancel::Cancel;
use crate::model::{ConflictSide, RepositoryLocation};
use crate::native_patch::attributes::ReadOrder;
use crate::native_patch::convert::{Converter, Crlf};
use crate::native_write::checkout_guards::Change;
use crate::native_write::guards::{self, FilterCheck, IndexView};
use crate::native_write::index_txn::IndexTxn;
use crate::native_write::worktree_guard::{MoveRequest, Wording, prove_move};
use crate::native_write::worktree_writer;
use crate::native_write::{self, failpoint, partial_error};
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

/// Resolves `path` with `side`'s version and stages it, under the repository's write lock (taken by the caller).
pub(crate) fn take(
    git: &Git,
    location: &RepositoryLocation,
    path: &str,
    side: ConflictSide,
    cancel: &Cancel,
) -> Result<()> {
    cancel.check()?;
    let repo = native_write::open_for_write(git, location, OP)?;
    crate::native_write::guards::refuse_sparse_checkout(&repo, OP)?;
    let workdir = native_write::resolved_folder(location.worktree_path.as_deref().expect("checked by open_for_write"));
    drop(repo);
    let mut txn = IndexTxn::begin(&workdir, OP)?;
    let conflict = match txn.index.conflict_get(Path::new(path)) {
        Ok(conflict) => conflict,
        Err(_) => return Err(git_error(format!("{path} has no conflict to resolve."), -1)),
    };
    // Git's `git add` leaves the line endings of an automatically converted file as they are when the index already
    // holds a CRLF copy of it, and in a conflict that copy is stage 2 (ours): the staged content is then the file's own
    // bytes (libgit2 would still normalize them, as it reads stage 0 only)
    let keeps_crlf = ours_copy_has_crlf(&txn.repo, conflict.our.as_ref())
        && converts_automatically(git, &txn.repo, &txn.index, path)?;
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
    native_write::guards::refuse_filtered_staging(git, &txn.repo, &txn.index, OP, &[path])?;
    // a private copy of the index in which the path holds what is on the disk now (and no other path is conflicted),
    // so that the proof sees a path whose file is what the index says and the move is the choice of a side
    let mut scratch = Index::open(txn.index_path()).map_err(|e| native_write::fatal(&e))?;
    let paths: Vec<Vec<u8>> = scratch
        .conflicts()
        .map_err(|e| native_write::fatal(&e))?
        .filter_map(|c| c.ok())
        .filter_map(|c| c.our.or(c.their).or(c.ancestor).map(|e| e.path))
        .collect();
    for other in paths {
        let name = String::from_utf8_lossy(&other).into_owned();
        scratch.conflict_remove(Path::new(&name)).map_err(|e| native_write::fatal(&e))?;
        // the other paths keep a plain entry of their own, so that they stay tracked for the proof
        if let Some(theirs) = conflict_any(&txn.index, &name) {
            let _ = scratch.add(&theirs);
        }
    }
    let on_disk = workdir.join(path);
    let present = std::fs::symlink_metadata(&on_disk);
    let mut current: Option<(Oid, u32)> = None;
    match present {
        Ok(meta) if meta.is_dir() => {
            return Err(unsupported_error(
                OP,
                format!("{path} is a folder on the disk, which this engine does not replace; nothing was changed"),
            ));
        }
        Ok(_) => {
            // the file as it is now, as `git add` would record it (the transaction's index has the repository's
            // rules; it is only edited in memory and is written only at the end)
            txn.index.add_path(Path::new(path)).map_err(|e| native_write::fatal(&e))?;
            if let Some(entry) = txn.index.get_path(Path::new(path), 0) {
                current = Some((entry.id, entry.mode));
                let _ = scratch.remove_path(Path::new(path));
                scratch.add(&entry).map_err(|e| native_write::fatal(&e))?;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let _ = scratch.remove_path(Path::new(path));
        }
        Err(error) => return Err(nothing_changed(format!("{path} could not be looked at ({error})"))),
    }
    let target = chosen.as_ref().map(|e| (e.id, e.mode));
    let moves =
        if current == target { Vec::new() } else { vec![Change { path: path.to_string(), old: current, new: target }] };
    let opened = git.open(&workdir)?;
    let request = MoveRequest { git, location: &opened, operation: OP, wording: WORDING, changes: &moves };
    let token = prove_move(&request, &txn.repo, &scratch)?;
    step("conflict:proved")?;
    cancel.check()?;

    step("conflict:files")?;
    let applied = match worktree_writer::apply(token, &mut scratch) {
        Ok(applied) => applied,
        Err(stopped) if stopped.changed => {
            return Err(partial_error(
                OP,
                format!(
                    "{}. The file may already hold the chosen version; the path is still conflicted. Choose again to \
                     finish.",
                    stopped.cause
                ),
            ));
        }
        Err(stopped) => return Err(nothing_changed(stopped.cause)),
    };
    if !applied.notices.is_empty() {
        return Err(partial_error(
            OP,
            format!(
                "{} could not be replaced and was left as it is; the path is still conflicted. Close what holds it \
                 and choose again.",
                applied.notices.join("; ")
            ),
        ));
    }

    // the index: one entry for the path (the writer's, with the file's stat), or none when the side deleted it
    let saved = failpoint("conflict:index").map_err(|e| e.to_string()).and_then(|()| {
        txn.index.conflict_remove(Path::new(path)).map_err(|e| e.message().to_string())?;
        let _ = txn.index.remove_path(Path::new(path));
        if chosen.is_some() {
            // `git add` of the file `git checkout` wrote: the cleaned bytes (line endings, attributes) and the mode the
            // configuration keeps, not the side's blob and mode as they are
            txn.stage_paths(git, OP, &[path]).map_err(|e| format!("{e:#}"))?;
            if keeps_crlf {
                let bytes = std::fs::read(workdir.join(path)).map_err(|e| e.to_string())?;
                let id = txn.repo.blob(&bytes).map_err(|e| e.message().to_string())?;
                if let Some(mut entry) = txn.index.get_path(Path::new(path), 0)
                    && entry.id != id
                {
                    entry.id = id;
                    txn.index.add(&entry).map_err(|e| e.message().to_string())?;
                }
            }
            if let Some(mut entry) = txn.index.get_path(Path::new(path), 0) {
                let wanted = mode_like_git(&txn.repo, reference_mode, entry.mode);
                if wanted != entry.mode {
                    entry.mode = wanted;
                    txn.index.add(&entry).map_err(|e| e.message().to_string())?;
                }
            } else {
                return Err("the file was written but the index has no entry for it".to_string());
            }
        }
        txn.commit_if_changed().map(|_| ()).map_err(|e| e.message().to_string())
    });
    if let Err(cause) = saved {
        return Err(partial_error(
            OP,
            format!(
                "The file holds the chosen version, but the index could not be saved ({cause}); the path is still \
                 conflicted. Choose again to finish."
            ),
        ));
    }
    worktree_writer::forget_record(location.git_directory.as_path());
    Ok(())
}

/// convert.c `has_crlf_in_index` for the "ours" copy: it has a CRLF and does not look binary.
fn ours_copy_has_crlf(repo: &git2::Repository, ours: Option<&IndexEntry>) -> bool {
    let Some(blob) = ours.and_then(|entry| repo.find_blob(entry.id).ok()) else { return false };
    let content = blob.content();
    let lone_cr = content.iter().enumerate().any(|(at, b)| *b == b'\r' && content.get(at + 1) != Some(&b'\n'));
    content.windows(2).any(|pair| pair == b"\r\n") && !content.contains(&0) && !lone_cr
}

/// Git's `ce_mode_from_stat` for a regular file: with `core.symlinks` off it stays a link where the entry it replaces is
/// one, and with `core.filemode` off it takes the entry's mode (100644 where there is none).
fn mode_like_git(repo: &git2::Repository, reference: Option<u32>, from_disk: u32) -> u32 {
    use crate::native_write::index_txn::Settings;
    const LINK: u32 = 0o120000;
    let regular = |mode: u32| mode == 0o100644 || mode == 0o100755;
    let settings = Settings::read(repo);
    if !settings.symlinks && regular(from_disk) && reference == Some(LINK) {
        return LINK;
    }
    if !settings.filemode && regular(from_disk) {
        return match reference {
            Some(mode) if regular(mode) => mode,
            _ => 0o100644,
        };
    }
    from_disk
}

/// Whether a file is converted only "automatically" (convert.c `convert_attrs` settled on one of the `auto` kinds:
/// `text=auto`, or no `text`, `crlf` or `eol` and `core.autocrlf` true or input), the case in which an index copy with
/// a CRLF stops the conversion on its way in. The decision is the shared converter's, from the attributes read as `git
/// add` reads them (the working file's `.gitattributes`, then the index's).
fn converts_automatically(git: &Git, repo: &git2::Repository, index: &Index, path: &str) -> Result<bool> {
    let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|e| native_write::fatal(&e))?;
    let converter = Converter::from_config(&config).map_err(|why| unsupported_error(OP.to_string(), why))?;
    let check = FilterCheck::new(git, repo, OP, ReadOrder::FileThenIndex)?;
    let resolved =
        check.resolve(path, &IndexView::new(repo, index)).map_err(|decline| guards::undecided(OP, &decline))?;
    match converter.plan(&resolved) {
        Ok(plan) => Ok(matches!(plan.crlf, Crlf::Auto | Crlf::AutoInput | Crlf::AutoCrlf)),
        // a filter or an encoding applies: Git runs it, and this engine does not
        Err(_) => {
            guards::refuse_named(OP, &[path.to_string()])?;
            Ok(false)
        }
    }
}

/// Any entry of a conflicted path (ours, else theirs, else the base), as a plain stage-0 entry.
fn conflict_any(index: &Index, path: &str) -> Option<IndexEntry> {
    let conflict = index.conflict_get(Path::new(path)).ok()?;
    let mut entry = conflict.our.or(conflict.their).or(conflict.ancestor)?;
    entry.flags &= !0x3000;
    Some(entry)
}
