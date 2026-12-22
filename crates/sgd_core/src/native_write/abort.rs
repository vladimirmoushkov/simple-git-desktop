//! Going back to a commit without losing what is not part of it: `git reset --merge`, as the abort of a cherry-pick and
//! of a merge run it.
//!
//! Everything is decided under `index.lock` and before the first file changes. The files come first and the index after
//! them, and a stop in between can be repeated: the record of the first try says which files it wrote.

use super::checkout_guards::{self, Change};
use super::index_txn::{IndexTxn, Settings};
use super::integrate::{MERGE_WORDING, adopt_working_files};
use super::worktree_guard::{self, MoveRequest};
use super::worktree_writer::{self, GITLINK};
use crate::Git;
use crate::cancel::Cancel;
use crate::model::RepositoryLocation;
use crate::process::{GitError, git_error, unsupported_error};
use crate::progress::Progress;
use anyhow::Result;
use git2::{Index, IndexEntry, IndexTime, Oid, Repository};
use std::path::Path;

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
        unsupported_error(
            operation.to_string(),
            format!("the name of {} is not UTF-8 text; nothing was changed", bytes.escape_ascii()),
        )
    })
}

/// The unmerged paths of the index, sorted, each with the commit of a submodule that is one of its sides.
fn unmerged_paths(index: &Index, operation: &str) -> Result<Vec<(String, Option<Oid>)>> {
    let mut found: Vec<(String, Option<Oid>)> = Vec::new();
    for entry in index.iter().filter(|entry| (entry.flags >> 12) & 3 != 0) {
        let path = text_of(&entry.path, operation)?;
        let commit = (entry.mode == GITLINK).then_some(entry.id);
        // (the stages of a path follow each other)
        match found.last_mut().filter(|last| last.0 == path) {
            Some(last) => last.1 = last.1.or(commit),
            None => found.push((path, commit)),
        }
    }
    Ok(found)
}

/// The index as the move is to see it: an unmerged path is an ordinary entry holding what the working folder has (the
/// person's half-done resolution included), so the target's version replaces it, or it goes when the target has none.
/// A submodule in conflict whose folder is there is at the target's commit, whatever is checked out in it: Git does not
/// look into it.
fn settle(
    index: &mut Index,
    workdir: &Path,
    unmerged: &[(String, Option<Oid>)],
    target: &git2::Tree<'_>,
) -> Result<()> {
    for (path, commit) in unmerged {
        adopt_working_files(index, workdir, std::slice::from_ref(path));
        if let Some(commit) = commit
            && is_folder(&workdir.join(path))
        {
            let goal = target.get_path(Path::new(path)).ok().filter(|entry| entry.filemode() as u32 == GITLINK);
            let id = goal.map_or(*commit, |entry| entry.id());
            index.add(&submodule_entry(path, id)).map_err(|e| super::fatal(&e))?;
        }
    }
    Ok(())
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
    pub progress: Option<&'a dyn Fn(Progress)>,
    pub cancel: &'a Cancel,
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
/// `allowed` is asked under the index lock, with the index as it is, before anything changes.
pub(super) fn go_back(
    how: &GoBack<'_>,
    repo: &Repository,
    allowed: &dyn Fn(&IndexTxn) -> Result<()>,
) -> Result<WentBack> {
    let refused = |said: String| {
        git_error(format!("{said}\nfatal: Could not reset index file to revision '{}'.", how.label), 128)
    };
    let mut txn = IndexTxn::begin(&super::resolved_folder(repo.path()), how.operation)?;
    allowed(&txn)?;
    let workdir = txn.repo.workdir().map(Path::to_path_buf).unwrap_or_default();
    let unmerged = unmerged_paths(&txn.index, how.operation)?;
    let target = txn.repo.find_commit(how.target).and_then(|commit| commit.tree()).map_err(|e| super::fatal(&e))?;
    settle(&mut txn.index, &workdir, &unmerged, &target)?;
    let settled = txn.index.write_tree_to(&txn.repo).map_err(|e| super::fatal(&e))?;
    let from = txn.repo.find_tree(settled).map_err(|e| super::fatal(&e))?;
    let mut changes = checkout_guards::changes_for(&txn.repo, Some(&from), &target, how.operation)?;
    drop((from, target));
    // such a submodule is only taken out of the index: a path that is settled and has no file there is just that
    let left = submodules_left(&workdir, &changes);
    if !left.is_empty() {
        changes.retain(|change| !left.contains(&change.path));
        adopt_working_files(&mut txn.index, &workdir, &left);
    }

    // What Git refuses first: a staged path whose working file is not what the index has. A file that is not there is
    // accepted, as Git's `verify_uptodate` does, and a submodule may be at any commit: Git does not look.
    let staged = changes.iter().filter(|change| !unmerged.iter().any(|(path, _)| *path == change.path));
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
                dirty.push(text_of(path, how.operation)?);
            }
        }
    }
    let request = MoveRequest {
        git: how.git,
        location: how.location,
        operation: how.operation,
        wording: MERGE_WORDING,
        changes: &changes,
    };
    // The proof takes a changed file as done when an earlier try recorded that it wrote it and it holds the target's
    // bytes. It does not look at what kind of file it is, so that is asked here. A proof that ends before it judged the
    // files says nothing about them.
    let proof = worktree_guard::prove_move(&request, &txn.repo, &txn.index);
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

    let files_done = |done: usize, total: usize| {
        if let Some(report) = how.progress {
            report(Progress {
                phase: "Updating files".to_string(),
                percent: (total > 0).then(|| (done * 100 / total) as i32),
                completed: Some(done as i64),
                total: Some(total as i64),
                can_cancel: false,
                is_remote: false,
                detail: None,
            });
        }
    };
    let report = how.progress.map(|_| &files_done as &dyn Fn(usize, usize));
    let applied = match worktree_writer::apply_with_progress(token, &mut txn.index, report) {
        Ok(applied) => applied,
        Err(stopped) if stopped.changed => {
            return Err(super::partial_error(
                how.operation,
                format!(
                    "Some files were written, but the branch and the saved index were not changed. Cause: {}. Fix \
                     that and try again.",
                    stopped.cause
                ),
            ));
        }
        Err(stopped) => return Err(git_error(format!("fatal: {}; nothing was changed", stopped.cause), 128)),
    };
    // the files the write made are up to date, as Git marks them (a converted one keeps its size); the others that are
    // racily clean are compared by the attributes that are there now, as Git does when it writes the index
    txn.mark_fresh(applied.written.iter().cloned());
    let git_dir = txn.repo.path().to_path_buf();
    let compared = super::staging::smudge_racy_entries(&mut txn, how.git, how.operation);
    let rewritten = compared.and_then(|()| txn.commit_if_changed()).map_err(|error| {
        super::partial_error(
            how.operation,
            format!("The files were written, but the index could not be saved ({}). Try again.", error.message()),
        )
    })?;
    worktree_writer::forget_record(&git_dir);
    let mut notices = applied.notices;
    notices.extend(left.iter().map(|path| format!("{path} was left in place: it is a submodule, and it holds files")));
    Ok(WentBack { rewritten, notices })
}
