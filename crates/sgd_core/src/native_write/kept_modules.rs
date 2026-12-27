//! The repositories that the submodules of a linked worktree have in its registration (`worktrees/<id>/modules/<name>`). They
//! are there and nowhere else, and go with the registration: commits that were not pushed, stashes, what is staged, Git LFS
//! files. Git 2.56.1 asks about them only while the worktree's folder is there; when it is gone, `git worktree remove` and `git
//! worktree prune` delete them without a word. Here only a removal with `--force` of a worktree whose folder is there does
//! that (`native_kept_modules.rs`).
//!
//! Any repository there is a reason to refuse, whatever it holds. Nothing is opened: where a folder has a file in it, its
//! repository begins, also one that is damaged. What cannot be looked at counts as one. (`kept_commits::repositories_in` asks for
//! a repository that can be counted, and so passes by one of which only objects and an index are left.)

use crate::Cancel;
use crate::kept_commits::{AtMost, count_kept_commits};
use crate::links::is_link;
use crate::set_aside::{self, named, shown};
use anyhow::Result as Outcome;
use std::path::{Path, PathBuf};

/// So many folders are looked into above the repositories. (A name with slashes has one for each.)
const FOLDERS: usize = 1_000;

/// What file managers leave in any folder: it makes none a repository. (No file of a repository has such a name.)
fn is_of_a_file_manager(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default();
    [".DS_Store", "desktop.ini", "Thumbs.db"].iter().any(|one| name.eq_ignore_ascii_case(one))
}

/// The topmost folders below `modules` that hold a file, by their paths from it: the names of the submodules.
fn repositories(modules: &Path) -> Result<Vec<PathBuf>, String> {
    match modules.symlink_metadata() {
        Err(error) if crate::not_there::is_missing(&error) => return Ok(Vec::new()),
        Err(error) => return Err(format!("{} could not be looked at ({error})", modules.display())),
        // (a link goes as a link: what it leads to stays)
        Ok(meta) if !meta.is_dir() || is_link(&meta) => return Ok(Vec::new()),
        Ok(_) => {}
    }
    let mut found = Vec::new();
    let mut folders = vec![modules.to_path_buf()];
    let mut looked = 0;
    while let Some(at) = folders.pop() {
        looked += 1;
        if looked > FOLDERS {
            return Err(format!("{} has more than {FOLDERS} folders to look into", modules.display()));
        }
        let entries = set_aside::entries(&at)
            .map_err(|(path, error)| format!("{} could not be looked at ({error})", path.display()))?;
        let is_folder = |(_, meta): &(PathBuf, std::fs::Metadata)| meta.is_dir() && !is_link(meta);
        if at != modules && entries.iter().any(|entry| !is_folder(entry) && !is_of_a_file_manager(&entry.0)) {
            found.push(at.strip_prefix(modules).unwrap_or(&at).to_path_buf());
            continue;
        }
        folders.extend(entries.into_iter().filter(is_folder).map(|(path, _)| path));
    }
    found.sort();
    Ok(found)
}

/// Why the registration at `registration` must not be deleted, with the way out. None: no submodule has a repository in it.
/// (A repository there leads to the working folder that is gone: no Git command works in it, and this app does not open it.)
pub(crate) fn reason(registration: &Path) -> Option<String> {
    let modules = registration.join("modules");
    let (what, folder) = match repositories(&modules) {
        Ok(found) if found.is_empty() => return None,
        Ok(found) if found.len() == 1 => {
            let place = modules.join(&found[0]);
            let what = format!("the only repository of the submodule {} of this worktree is", shown(&found[0]));
            (format!("{what} in {}", place.display()), "that folder")
        }
        Ok(found) => {
            let names: Vec<String> = found.iter().map(|name| shown(name)).collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let what = format!("the only repositories of the submodules {} of this worktree are", named(&names));
            (format!("{what} in {}", modules.display()), "the folder of each")
        }
        Err(why) => {
            (format!("submodules of this worktree may still have their only repositories: {why}"), "what you need")
        }
    };
    Some(format!(
        "{what}. Commits that were not pushed, stashes and staged changes would be deleted with it. To keep them, copy {folder} \
         into a new, empty folder and name the copy \".git\". Then delete the line that begins with \"worktree\" from the file \
         \"config\" in the copy, not in the original: now the new folder opens in this app, and in Git, as a repository with \
         everything in it. When you need nothing more of the original, delete it and try again"
    ))
}

/// The same with what would be lost, for a person who wants the registration gone. That is counted before anything is set aside
/// or deleted, and does not decide: a repository with nothing to count can have staged changes. The error: `cancel`.
pub(crate) fn counted_reason(registration: &Path, cancel: &Cancel) -> Outcome<Option<String>> {
    let Some(reason) = reason(registration) else { return Ok(None) };
    let counted = in_all_of(&registration.join("modules"), cancel);
    cancel.check()?;
    let what = match counted {
        Ok(counts) => said(&counts),
        Err(why) => format!("How many commits and stashes these are could not be counted: {why}"),
    };
    Ok(Some(format!("{reason}. {what}")))
}

/// More than that is "more than".
const COUNTED: usize = 1_000;

/// Commits, stashes, and commits that only a reflog names, of every repository below `modules`, also of those inside others.
fn in_all_of(modules: &Path, cancel: &Cancel) -> Result<[AtMost; 3], String> {
    let mut sum = [AtMost { number: 0, more: false }; 3];
    let mut folders = vec![modules.to_path_buf()];
    while let Some(modules) = folders.pop() {
        for name in repositories(&modules)? {
            let repository = modules.join(name);
            let kept = count_kept_commits(&repository, COUNTED, cancel).map_err(|error| format!("{error:#}"))?;
            for (sum, one) in sum.iter_mut().zip([kept.commits, kept.stashes, kept.only_in_reflogs]) {
                *sum = AtMost { number: sum.number + one.number, more: sum.more || one.more };
            }
            folders.push(repository.join("modules"));
        }
    }
    Ok(sum)
}

fn said([commits, stashes, only_in_reflogs]: &[AtMost; 3]) -> String {
    let number = |count: &AtMost, one: &str, many: &str| match count {
        AtMost { number: 1, more: false } => format!("1 {one}"),
        AtMost { number, more } => format!("{}{number} {many}", if *more { "more than " } else { "" }),
    };
    let mut found = Vec::new();
    if commits.number > 0 {
        found.push(number(commits, "commit that no remote branch has", "commits that no remote branch has"));
    }
    if stashes.number > 0 {
        found.push(number(stashes, "stash", "stashes"));
    }
    if only_in_reflogs.number > 0 {
        let many = "older commits that only a reflog still names";
        found.push(number(only_in_reflogs, "older commit that only a reflog still names", many));
    }
    let known = "as far as the last fetch tells";
    match found.pop() {
        None => format!("Every commit there is on a remote branch, {known}, and there is no stash"),
        Some(last) if found.is_empty() => format!("Counted there, {known}: {last}"),
        Some(last) => format!("Counted there, {known}: {} and {last}", found.join(", ")),
    }
}

/// For a message whose way out is a command of Git that deletes the registration.
pub(crate) fn warning(registration: &Path) -> Option<String> {
    let reason = reason(registration)?;
    Some(format!("Do not run 'git worktree prune' or 'git worktree remove' before you have looked at this: {reason}."))
}
