//! Reads for a branch move that the guard in `worktree_guard` builds on: the files two trees differ in, the staged
//! changes a move would replace (Git refuses: "would be overwritten"), and the submodule folders a move would remove
//! (Git leaves them in place). Every function here only reads; a refusal changes nothing.

use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use git2::{Delta, Index, Oid, Repository, Tree};
use std::path::Path;

const GITLINK: u32 = 0o160000;

/// One path the move from one tree to another changes, with what each side has (id and mode; `None` when absent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub old: Option<(Oid, u32)>,
    pub new: Option<(Oid, u32)>,
}

/// The files that differ between `from` (None: nothing) and `to`, for a branch switch.
pub fn changes(repo: &Repository, from: Option<&Tree<'_>>, to: &Tree<'_>) -> Result<Vec<Change>> {
    changes_for(repo, from, to, "switch branches")
}

/// [`changes`] for another operation: `operation` names it in the refusal for a path that is not text ("pull").
pub fn changes_for(repo: &Repository, from: Option<&Tree<'_>>, to: &Tree<'_>, operation: &str) -> Result<Vec<Change>> {
    let diff = repo.diff_tree_to_tree(from, Some(to), None).map_err(|e| super::fatal(&e))?;
    let side = |file: git2::DiffFile<'_>| -> Option<(Oid, u32)> {
        // (an early Git wrote the mode 100664 into trees; it is an ordinary file, in the index too)
        let mode = match file.mode() {
            git2::FileMode::BlobGroupWritable => git2::FileMode::Blob,
            mode => mode,
        };
        (!file.id().is_zero()).then(|| (file.id(), i32::from(mode) as u32))
    };
    let mut out = Vec::new();
    for delta in diff.deltas() {
        // a path that is not text is refused, never skipped: its working file and index entry would not be looked at
        let raw = delta.new_file().path_bytes().or_else(|| delta.old_file().path_bytes());
        let Some(path) = raw.and_then(|bytes| std::str::from_utf8(bytes).ok()) else {
            return Err(unsupported_error(
                operation,
                "a path that is not valid UTF-8 text is in the way; this engine cannot look after such files; nothing was changed"
                    .to_string(),
            ));
        };
        let (old, new) = match delta.status() {
            Delta::Added => (None, side(delta.new_file())),
            Delta::Deleted => (side(delta.old_file()), None),
            _ => (side(delta.old_file()), side(delta.new_file())),
        };
        out.push(Change { path: path.to_string(), old, new });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    // a change of kind (a file that becomes a link, or the reverse) comes as a deletion and an addition of one path:
    // it is one change, with both sides, or a staged deletion would pass as "already what the target has"
    let mut merged: Vec<Change> = Vec::with_capacity(out.len());
    for change in out {
        match merged.last_mut() {
            Some(last) if last.path == change.path => {
                last.old = last.old.or(change.old);
                last.new = last.new.or(change.new);
            }
            _ => merged.push(change),
        }
    }
    Ok(merged)
}

/// Git's wording for a move that would lose local changes: `verb` is "checkout" for a switch, `advice` the last line.
pub fn would_be_overwritten_with(paths: &[String], verb: &str, advice: &str) -> anyhow::Error {
    let mut list = String::new();
    for path in paths {
        list.push_str(&format!("\t{path}\n"));
    }
    git_error(
        format!(
            "error: Your local changes to the following files would be overwritten by {verb}:\n{list}{advice}\nAborting"
        ),
        1,
    )
}

/// Git's wording when staged files and files changed in the working folder both stand in the way: one list for each
/// kind, each with its verb and advice (Git prints the staged ones first), under one "Aborting". Empty lists are left
/// out; with one kind it is [`would_be_overwritten_with`].
pub fn would_be_overwritten_lists(lists: &[&[String]], verb: &str, advice: &str) -> anyhow::Error {
    let mut text = String::new();
    for paths in lists.iter().filter(|paths| !paths.is_empty()) {
        text.push_str(&format!("error: Your local changes to the following files would be overwritten by {verb}:\n"));
        for path in *paths {
            text.push_str(&format!("\t{path}\n"));
        }
        text.push_str(&format!("{advice}\n"));
    }
    text.push_str("Aborting");
    git_error(text, 1)
}

/// The stage-0 entry of exactly this path. With `core.ignorecase` libgit2's `get_path` finds `K.log` when the index
/// holds `k.log`, which is another path to Git's checkout (a capitals-only rename is a removal and an addition); a
/// different spelling found is looked for again among all entries, which only happens for such names.
pub fn exact_entry(index: &Index, path: &str) -> Option<git2::IndexEntry> {
    let found = index.get_path(Path::new(path), 0)?;
    if found.path == path.as_bytes() {
        return Some(found);
    }
    index.iter().find(|entry| (entry.flags >> 12) & 3 == 0 && entry.path == path.as_bytes())
}

/// Git's wording for a switch that would lose local changes.
pub fn would_be_overwritten(paths: &[String]) -> anyhow::Error {
    would_be_overwritten_with(paths, "checkout", "Please commit your changes or stash them before you switch branches.")
}

/// Git refuses a switch while the index has unmerged entries.
pub fn refuse_unmerged(index: &Index) -> Result<()> {
    if index.has_conflicts() {
        return Err(git_error("error: you need to resolve your current index first", 1));
    }
    Ok(())
}

/// Staged changes the switch would replace: for every path the move changes, the index must hold what the branch
/// being left has (a clean path) or what the branch being entered has (already staged the same way). Anything else is
/// a staged change the checkout would overwrite, whatever the working file looks like.
pub fn refuse_staged_changes(index: &Index, changes: &[Change]) -> Result<()> {
    let found = staged_conflicts(index, changes);
    if found.is_empty() { Ok(()) } else { Err(would_be_overwritten(&found)) }
}

/// The paths of `changes` whose index entry is neither what the move leaves nor what it brings: staged changes the move
/// would overwrite. The caller words the refusal: Git lists them apart from the files changed in the working folder
/// (see [`would_be_overwritten_lists`]), under the operation's own verb.
pub fn staged_conflicts(index: &Index, changes: &[Change]) -> Vec<String> {
    let mut found = Vec::new();
    for change in changes {
        let staged = exact_entry(index, &change.path).map(|entry| (entry.id, entry.mode));
        if staged == change.old || staged == change.new {
            continue;
        }
        found.push(change.path.clone());
    }
    found
}

/// A submodule folder the branch being entered does not have: libgit2 removes the folder with its files, ignored
/// files and uncommitted work; Git keeps it. Refused while the folder holds anything. `gone` says why the folder is
/// going, in the caller's words (`Wording::submodule_gone`).
pub fn refuse_submodule_removal(workdir: &Path, operation: &str, gone: &str, changes: &[Change]) -> Result<()> {
    let mut held = Vec::new();
    for change in changes {
        let leaves = matches!(change.old, Some((_, mode)) if mode == GITLINK)
            && !matches!(change.new, Some((_, mode)) if mode == GITLINK);
        if !leaves {
            continue;
        }
        let folder = workdir.join(&change.path);
        let has_content = match std::fs::read_dir(&folder) {
            Ok(mut entries) => entries.next().is_some(),
            Err(_) => std::fs::symlink_metadata(&folder).is_ok(),
        };
        if has_content {
            held.push(change.path.clone());
        }
    }
    if held.is_empty() {
        return Ok(());
    }
    Err(unsupported_error(
        operation,
        format!(
            "the folder of the submodule {} {gone}, and it holds files; Git \
             leaves such a folder in place, and this engine would remove it with everything in it. Nothing was changed",
            held.join(", ")
        ),
    ))
}
