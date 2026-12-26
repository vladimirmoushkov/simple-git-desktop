//! The repositories that the submodules of a linked worktree have in its registration (`worktrees/<id>/modules/<name>`). They
//! are there and nowhere else, and go with the registration: commits that were not pushed, stashes, what is staged, Git LFS
//! files. Git 2.56.1 asks about them only while the worktree's folder is there; when it is gone, `git worktree remove` and `git
//! worktree prune` delete them without a word. Here only a removal with `--force` of a worktree whose folder is there does
//! that (`native_kept_modules.rs`).
//!
//! Any repository there is a reason to refuse, whatever it holds. Nothing is opened: where a folder has a file in it, its
//! repository begins, also one that is damaged. What cannot be looked at counts as one.

use crate::set_aside::{self, is_link, named, shown};
use std::path::{Path, PathBuf};

/// So many folders are looked into above the repositories. (A name with slashes has one for each.)
const FOLDERS: usize = 1_000;

/// The topmost folders below `modules` that hold a file, by their paths from it: the names of the submodules.
fn repositories(modules: &Path) -> Result<Vec<PathBuf>, String> {
    match modules.symlink_metadata() {
        Err(error) if crate::not_there::is_missing(&error) => return Ok(Vec::new()),
        Err(error) => return Err(format!("{} could not be looked at ({error})", modules.display())),
        // (a link goes as a link: what it leads to stays)
        Ok(meta) if !meta.is_dir() || is_link(modules, &meta) => return Ok(Vec::new()),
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
        let is_folder = |(path, meta): &(PathBuf, std::fs::Metadata)| meta.is_dir() && !is_link(path, meta);
        if at != modules && entries.iter().any(|entry| !is_folder(entry)) {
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

/// For a message whose way out is a command of Git that deletes the registration.
pub(crate) fn warning(registration: &Path) -> Option<String> {
    let reason = reason(registration)?;
    Some(format!("Do not run 'git worktree prune' or 'git worktree remove' before you have looked at this: {reason}."))
}
