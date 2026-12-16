//! What libgit2's checkout does that `git switch` does not, found before the checkout starts and refused by name.
//!
//! libgit2's safe checkout compares the working tree with the commit it leaves, so it does not notice:
//! - staged changes that the switch would replace (Git refuses: "would be overwritten");
//! - a submodule's folder that is removed with everything in it (Git leaves it in place);
//! - on a case-insensitive file system, an untracked `C.TXT` where the branch brings `c.txt`, or a file the branch
//!   renames only in capitals (Git's index knows both are one file; the private index of a write has no such setting).
//!
//! Every function here only reads; a refusal changes nothing.

use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use git2::{Delta, Index, Oid, Repository, Tree};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const GITLINK: u32 = 0o160000;

/// One path the move from one tree to another changes, with what each side has (id and mode; `None` when absent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub old: Option<(Oid, u32)>,
    pub new: Option<(Oid, u32)>,
}

/// The files that differ between `from` (None: nothing) and `to`.
pub fn changes(repo: &Repository, from: Option<&Tree<'_>>, to: &Tree<'_>) -> Result<Vec<Change>> {
    let diff = repo.diff_tree_to_tree(from, Some(to), None).map_err(|e| super::fatal(&e))?;
    let side = |file: git2::DiffFile<'_>| -> Option<(Oid, u32)> {
        (!file.id().is_zero()).then(|| (file.id(), i32::from(file.mode()) as u32))
    };
    let mut out = Vec::new();
    for delta in diff.deltas() {
        // a path that is not text is refused, never skipped: its working file and index entry would not be looked at
        let raw = delta.new_file().path_bytes().or_else(|| delta.old_file().path_bytes());
        let Some(path) = raw.and_then(|bytes| std::str::from_utf8(bytes).ok()) else {
            return Err(unsupported_error(
                "switch branches",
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

/// Git's wording for a switch that would lose local changes.
pub fn would_be_overwritten(paths: &[String]) -> anyhow::Error {
    let mut list = String::new();
    for path in paths {
        list.push_str(&format!("\t{path}\n"));
    }
    git_error(
        format!(
            "error: Your local changes to the following files would be overwritten by checkout:\n{list}\
             Please commit your changes or stash them before you switch branches.\nAborting"
        ),
        1,
    )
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
    let mut found = Vec::new();
    for change in changes {
        let staged = index.get_path(Path::new(&change.path), 0).map(|entry| (entry.id, entry.mode));
        if staged == change.old || staged == change.new {
            continue;
        }
        found.push(change.path.clone());
    }
    if found.is_empty() { Ok(()) } else { Err(would_be_overwritten(&found)) }
}

/// A submodule folder the branch being entered does not have: libgit2 removes the folder with its files, ignored
/// files and uncommitted work; Git keeps it. Refused while the folder holds anything.
pub fn refuse_submodule_removal(workdir: &Path, changes: &[Change]) -> Result<()> {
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
            Err(_) => folder.exists(),
        };
        if has_content {
            held.push(change.path.clone());
        }
    }
    if held.is_empty() {
        return Ok(());
    }
    Err(unsupported_error(
        "switch branches",
        format!(
            "the folder of the submodule {} is not part of the branch you are switching to, and it holds files; Git \
             leaves such a folder in place, and this engine would remove it with everything in it. Nothing was changed",
            held.join(", ")
        ),
    ))
}

fn fold(text: &str) -> String {
    text.to_ascii_lowercase()
}

/// With `core.ignorecase`: a path the branch adds that differs from a path it removes only in capitals (a file
/// renamed `A.txt` to `a.txt` in the target branch), and a name already on disk, untracked, that differs from one the
/// branch brings only in capitals. Git's case-insensitive index treats each pair as one file; libgit2's private index
/// does not, and would overwrite or remove the user's file.
pub fn refuse_case_collisions(workdir: &Path, ignorecase: bool, changes: &[Change]) -> Result<()> {
    if !ignorecase {
        return Ok(());
    }
    let removed: HashMap<String, &str> =
        changes.iter().filter(|c| c.new.is_none()).map(|c| (fold(&c.path), c.path.as_str())).collect();
    let added: Vec<&Change> = changes.iter().filter(|c| c.old.is_none()).collect();
    for change in &added {
        if let Some(other) = removed.get(&fold(&change.path))
            && *other != change.path
        {
            return Err(collision(&change.path, other, "the branch you are leaving has"));
        }
    }
    let mut listed: HashMap<PathBuf, Vec<String>> = HashMap::new();
    for change in &added {
        let mut folder = workdir.to_path_buf();
        for part in change.path.split('/') {
            let names = listed.entry(folder.clone()).or_insert_with(|| {
                std::fs::read_dir(&folder)
                    .map(|entries| entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
                    .unwrap_or_default()
            });
            if let Some(clash) = names.iter().find(|name| name.as_str() != part && fold(name) == fold(part)) {
                return Err(collision(
                    &change.path,
                    &folder.join(clash).strip_prefix(workdir).unwrap_or(Path::new(clash)).to_string_lossy(),
                    "your working folder already has",
                ));
            }
            if !names.iter().any(|name| name == part) {
                break;
            }
            folder.push(part);
        }
    }
    Ok(())
}

fn collision(wanted: &str, existing: &str, who: &str) -> anyhow::Error {
    unsupported_error(
        "switch branches",
        format!(
            "{who} {existing}, and the branch brings {wanted}: the two names differ only in capitals, which this file \
             system treats as one file, and this engine cannot yet switch safely there. Nothing was changed"
        ),
    )
}
