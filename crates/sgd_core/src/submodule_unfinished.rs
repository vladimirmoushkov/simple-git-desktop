//! What a killed process left of a submodule it was adding or putting in place, and what of it is provably the app's own.
//!
//! The folder of the clone, and then the repository in `.git/modules/<name>`, hold a mark that names the process; it goes when
//! the submodule is added. With the mark of a process that is gone the next try uses the repository that is there. The folder
//! of the submodule is never emptied: only a `.git` file that leads to that repository and stands alone is taken away.
//! A submodule that is being initialized has a mark of its own in its repository, until its files are there.

use crate::native_write::lock_owner;
use crate::native_write::sparse_move::SKIP_WORKTREE;
use std::path::Path;

const MARK: &str = "sgd-adding";
const INITIALIZING: &str = "sgd-initializing";

/// Marks `folder` as this process's work.
pub(crate) fn mark(folder: &Path) -> std::io::Result<()> {
    crate::native_write::lock_file::write_whole(&folder.join(MARK), lock_owner::mark().as_bytes(), None)
}

pub(crate) fn unmark(folder: &Path) {
    let _ = std::fs::remove_file(folder.join(MARK));
}

/// Marks the repository `gitdir` of a submodule whose files this process puts in place.
pub(crate) fn mark_initializing(gitdir: &Path) -> std::io::Result<()> {
    crate::native_write::lock_file::write_whole(&gitdir.join(INITIALIZING), lock_owner::mark().as_bytes(), None)
}

pub(crate) fn unmark_initializing(gitdir: &Path) {
    let _ = std::fs::remove_file(gitdir.join(INITIALIZING));
}

/// Whether a process that is gone was putting the files of `gitdir` in place.
pub(crate) fn is_half_initialized(gitdir: &Path) -> bool {
    holds_left(gitdir, INITIALIZING)
}

/// Takes the locks and the records away that the killed process held in `gitdir`. Only for a repository with the mark of a
/// process that is gone, when neither `folder` nor another one (of a linked worktree) leads to it: nobody else works in there.
pub(crate) fn clear_locks(gitdir: &Path, folder: &Path) {
    if folder.join(".git").symlink_metadata().is_ok()
        || crate::submodule_clone::used_by_another(gitdir, folder).is_some()
    {
        return;
    }
    for name in ["index.lock", "HEAD.lock", "config.lock", "packed-refs.lock", "sgd-switch-owner", "sgd-written"] {
        let _ = std::fs::remove_file(gitdir.join(name));
    }
}

/// Whether the files of HEAD and its index are all there: the process was killed after its last file. (What the person
/// changed since counts as missing: the folder is named then, and nothing in it is touched. What the submodule's own sparse
/// checkout leaves out is not missing.)
pub(crate) fn has_every_file(repo: &git2::Repository) -> bool {
    let same = || {
        let tree = repo.head()?.peel_to_tree()?;
        let staged = repo.diff_tree_to_index(Some(&tree), None, None)?.deltas().len();
        let index = repo.index()?;
        let left_out = |delta: &git2::DiffDelta<'_>| {
            let path = delta.old_file().path().filter(|_| delta.status() == git2::Delta::Deleted);
            let entry = path.and_then(|path| index.get_path(path, 0));
            entry.is_some_and(|entry| entry.flags_extended & SKIP_WORKTREE != 0)
        };
        let differs = repo.diff_tree_to_workdir(Some(&tree), None)?.deltas().filter(|delta| !left_out(delta)).count();
        Ok::<_, git2::Error>(staged + differs == 0)
    };
    repo.path().join("index").is_file() && same().unwrap_or(false)
}

/// Whether `folder` holds the mark of a process that is gone, or of this one, which does nothing else in the repository while
/// it has its write lock.
fn is_left(folder: &Path) -> bool {
    holds_left(folder, MARK)
}

fn holds_left(folder: &Path, mark: &str) -> bool {
    std::fs::read_to_string(folder.join(mark)).is_ok_and(|text| lock_owner::mark_is_left(&text, folder))
}

/// Whether the repository `gitdir` is what a stopped add of the submodule at `url` left.
pub(crate) fn is_ours(gitdir: &Path, url: &str) -> bool {
    let address =
        || crate::config_value::text(&git2::Config::open(&gitdir.join("config")).ok()?, "remote.origin.url").ok()?;
    is_left(gitdir) && address().as_deref() == Some(url)
}

/// The clones in `modules` that nobody goes on with.
pub(crate) fn sweep_stages(modules: &Path) {
    let Ok(entries) = std::fs::read_dir(modules) else { return };
    for entry in entries.flatten() {
        let stage = entry.path();
        if entry.file_name().to_string_lossy().starts_with(".s")
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && is_left(&stage)
        {
            crate::network::remove_clone(&stage.join(".git"));
            unmark(&stage);
            let _ = std::fs::remove_dir(&stage);
        }
    }
}

/// Takes the `.git` file away that a killed process was writing into `folder`, or with `whole` had written, when nothing else is
/// in there. `pointer`: what that file says.
pub(crate) fn clear_pointer(folder: &Path, pointer: &str, whole: bool) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    let mut ours = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else { return };
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_file = entry.file_type().is_ok_and(|kind| kind.is_file());
        // (one that cannot be read is not known to be the app's)
        let Some(text) = is_file.then(|| std::fs::read(entry.path()).ok()).flatten() else { return };
        let written = whole && name == ".git" && text == pointer.as_bytes();
        // (`.git.sgd-<process>-<number>`, see `lock_file::write_whole`)
        let writer = name.strip_prefix(".git.sgd-").and_then(|rest| rest.split_once('-')?.0.parse().ok());
        let begun =
            writer.is_some_and(|pid| lock_owner::pid_is_left(pid, folder)) && pointer.as_bytes().starts_with(&text);
        if !written && !begun {
            return;
        }
        ours.push(entry.path());
    }
    for file in ours {
        let _ = std::fs::remove_file(file);
    }
}

/// Whether the files of the stopped add are all in `folder`: it is a checkout of `gitdir` on `branch` (any, without one).
pub(crate) fn is_checked_out(folder: &Path, gitdir: &Path, pointer: &str, branch: Option<&str>) -> bool {
    let on_branch = |repo: &git2::Repository| {
        let Ok(head) = repo.head() else { return false };
        branch
            .filter(|branch| !branch.is_empty())
            .is_none_or(|branch| head.name().ok() == Some(&format!("refs/heads/{branch}")))
    };
    std::fs::read(folder.join(".git")).is_ok_and(|text| text == pointer.as_bytes())
        && ["index.lock", "HEAD.lock"].iter().all(|lock| !crate::native_write::left_name::is_held(&gitdir.join(lock)))
        && crate::other_repository::open(folder).is_ok_and(|repo| on_branch(&repo) && has_every_file(&repo))
}
