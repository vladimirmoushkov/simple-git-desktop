//! The local writes and the reads that go with them: port of the members of `GitRepository.cs` that are not
//! network operations (init, stage, unstage, commit, switch, branches, worktrees, pending tip, commit count) and of
//! the plumbing they share (`RunMutationAsync`, `MutateAsync`, `RequireWorktree`, `LinkedPath`).
//!
//! Clone, fetch, pull, push and the remote queries belong to the transport module.

use crate::Git;
use crate::cancel::Cancel;
use crate::errors::{git_error, unsupported_error};
use crate::model::*;
use crate::parse::ensure_object_id;
use crate::paths::full_path;
use crate::progress::Progress;
use crate::write_guard::WriteKind;
use anyhow::Result;
use std::path::{Path, PathBuf};

/// Compares two path texts the way the C# code does for worktree paths: ignoring case on Windows only.
pub(crate) fn same_text(left: &str, right: &str) -> bool {
    if cfg!(windows) { left.to_lowercase() == right.to_lowercase() } else { left == right }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// C#: `RequireWorktree`.
pub(crate) fn require_worktree(location: &RepositoryLocation) -> Result<PathBuf> {
    location.worktree_path.clone().ok_or_else(|| git_error("Select a working checkout.", -1))
}

/// C#: `LinkedPath`.
fn linked_path(worktree: &Worktree) -> Result<String> {
    if worktree.is_main || worktree.is_bare {
        return Err(git_error("Choose a linked worktree.", -1));
    }
    // (the shown text of a name that is not text could be the name of another worktree)
    worktree.path.to_str().map(str::to_string).ok_or_else(|| {
        unsupported_error(
            "change this worktree",
            format!("the path '{}' is not UTF-8 text; nothing was changed", worktree.path.display()),
        )
    })
}

/// C#: `FilePathspec`: the NUL-separated paths of `files` (a renamed file's old path too), without duplicates.
pub(crate) fn file_pathspec(files: &[Change], indexed: bool) -> Result<String> {
    if files.is_empty() {
        anyhow::bail!("Choose at least one file.");
    }
    let (mut paths, mut known): (Vec<&str>, std::collections::HashSet<&str>) = Default::default();
    for file in files {
        if known.insert(&file.path) {
            paths.push(&file.path);
        }
        let code = if indexed { file.index_code } else { file.worktree_code };
        if code == 'R'
            && let Some(old) = &file.old_path
            && known.insert(old)
        {
            paths.push(old);
        }
    }
    let mut selection = paths.join("\0");
    selection.push('\0');
    Ok(selection)
}

/// A branch name where Git parses it as a value, not as one of its own options: the commands that take a name in
/// option position (`switch --create`, `worktree add -b`, `submodule add -b`) would read a leading `-` as a flag,
/// and a name with a newline or a control character has no place in a ref name at all.
pub(crate) fn ensure_branch_name(name: &str) -> Result<()> {
    if name.is_empty() || name.starts_with('-') || name.chars().any(|c| c.is_control()) {
        anyhow::bail!("\"{name}\" is not a branch name.");
    }
    Ok(())
}

impl Git {
    /// `git init --initial-branch=main` in `directory`, then opens it. C#: `InitializeAsync`.
    pub fn initialize(&self, directory: &Path) -> Result<RepositoryLocation> {
        crate::native_write::init(self, directory, "main")
    }

    /// `git add -A` for the files (a renamed file's old path too). C#: `StageAsync`. In
    /// process (`native_write::staging`).
    pub fn stage(&self, location: &RepositoryLocation, files: &[Change]) -> Result<()> {
        self.stage_cancellable(location, files, &Cancel::new())
    }

    /// `stage`, which stops (nothing staged, no lock left) when `cancel` is cancelled, also while it works through a large
    /// selection.
    pub fn stage_cancellable(&self, location: &RepositoryLocation, files: &[Change], cancel: &Cancel) -> Result<()> {
        self.stage_agreed(location, files, None, cancel)
    }

    /// `stage_cancellable`. In a sparse checkout the built-in engine asks before it marks a conflict outside the checkout as
    /// resolved whose file is not there, because the file is then recorded as deleted. It ends with
    /// [`StageDeletes`](crate::StageDeletes) and nothing changed; `agreed` is the one the person has seen and agreed to. When
    /// the files are others by then, it asks again.
    pub fn stage_agreed(
        &self,
        location: &RepositoryLocation,
        files: &[Change],
        agreed: Option<&crate::StageDeletes>,
        cancel: &Cancel,
    ) -> Result<()> {
        self.stage_with_progress(location, files, agreed, None, cancel)
    }

    /// `stage_agreed` that says how far it is while the contents of Git LFS files are stored
    /// ([`Progress::STORING_LARGE_FILES`]). `cancel` is heard within a file too, until the index is written.
    pub fn stage_with_progress(
        &self,
        location: &RepositoryLocation,
        files: &[Change],
        agreed: Option<&crate::StageDeletes>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        self.in_write_lock(location, WriteKind::Stage, cancel, None, || {
            crate::native_write::staging::stage(self, location, files, agreed, progress, cancel)
        })
    }

    /// `git restore --staged` for the files, or `git rm --cached` before the first commit. C#: `UnstageAsync`.
    pub fn unstage(&self, location: &RepositoryLocation, files: &[Change]) -> Result<()> {
        self.unstage_cancellable(location, files, &Cancel::new())
    }

    /// `unstage`, with `cancel` as in [`Git::stage_cancellable`].
    pub fn unstage_cancellable(&self, location: &RepositoryLocation, files: &[Change], cancel: &Cancel) -> Result<()> {
        self.in_write_lock(location, WriteKind::Unstage, cancel, None, || {
            crate::native_write::staging::unstage(self, location, files, cancel)
        })
    }

    /// `git commit --message`, with `default_identity` as `user.name` and `user.email` when it is complete.
    /// C#: `CommitAsync`, both variants.
    ///
    /// `cancel` ends it until the branch moves, also while a hook or the signing program runs. `progress` hears "Waiting"
    /// first when another write holds the lock.
    pub fn commit(
        &self,
        location: &RepositoryLocation,
        message: &str,
        default_identity: Option<&Identity>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        self.commit_checked(location, message, default_identity, None, progress, cancel).map(drop)
    }

    /// As `commit`, for what a person asks for while looking at `seen`: refused, with nothing changed, when the merge or
    /// other operation in progress is not the one `seen` has any more (ended, begun or another), or when the checkout is
    /// on another branch (the built-in engine). A merge committed as an ordinary commit would lose its side, and the
    /// other way round. Returns what the person should know afterwards: a state file that could not be removed.
    pub fn commit_as_seen(
        &self,
        location: &RepositoryLocation,
        message: &str,
        default_identity: Option<&Identity>,
        seen: &RepositoryStatus,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        self.commit_checked(location, message, default_identity, Some(seen), progress, cancel)
    }

    fn commit_checked(
        &self,
        location: &RepositoryLocation,
        message: &str,
        default_identity: Option<&Identity>,
        seen: Option<&RepositoryStatus>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        if message.trim().is_empty() {
            anyhow::bail!("A commit message is required.");
        }
        // In process: `cancel` also ends a hook that is running and stops the commit before its branch moves.
        let request = crate::native_write::CommitRequest {
            message: message.to_string(),
            default_identity: default_identity.cloned(),
        };
        self.in_write_lock_with_progress(location, WriteKind::Commit, cancel, progress, None, || {
            crate::native_write::commit::commit_with_progress(self, location, &request, seen, progress, cancel)
                .map(|made| made.notices)
        })
    }

    /// `git switch -- <branch>`. C#: `SwitchAsync`, both variants. `cancel` ends it until the first file is about to change,
    /// and after that only where the reports say so (`Progress::can_cancel`: Git LFS files are among those written).
    /// `progress` hears "Updating files" with how many are done.
    pub fn switch(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        self.switch_noticing(location, branch, progress, cancel).map(|_| ())
    }

    /// Downloads the large files (Git LFS) that a switch to `branch` needs and that are not here yet, and changes nothing else. For
    /// a switch that first puts the person's changes into a stash: call it before the stash is made, so that they don't stay in there
    /// when a download fails or is cancelled. Changes that would be in the way of the switch are no reason to refuse here.
    ///
    /// True: something was downloaded. False: nothing was missing, and nobody was asked. False is no proof that the switch will
    /// find everything: no object is read for this answer, so a damaged one of the right size counts as here. The switch reads
    /// it, and is the one that then downloads it again or refuses. The caller has to bring the changes back when it fails.
    ///
    /// The errors are those of the switch, and each means that nothing was changed.
    pub fn bring_large_files_for_switch(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<bool> {
        self.ahead_of_switch(location, branch, false, progress, cancel)
    }

    /// [`Git::bring_large_files_for_switch`] for a switch that a stash of all changes comes before: it is also refused for what
    /// would stop the switch after that stash (an ignored file in the way, for example), so that nothing is stashed for a
    /// switch that can't go. No error is no promise: a file can change in between, and in a sparse checkout, or where a changed
    /// `.gitattributes` or `.gitignore` goes into the stash, only the large files are looked at.
    pub fn check_switch_before_stash(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<bool> {
        self.ahead_of_switch(location, branch, true, progress, cancel)
    }

    fn ahead_of_switch(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        and_proves: bool,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<bool> {
        let branch = &*self.branch_name(location, branch);
        let mut looks = 0;
        self.in_write_lock_with_large_files(location, WriteKind::Switch, cancel, progress, |round| {
            looks += 1;
            crate::native_write::large_files_for_switch(self, location, branch, and_proves, cancel, round)
        })?;
        Ok(looks > 1)
    }

    /// As `switch`; also returns the notices of files that could not be written as the branch has them (Git prints them as
    /// warnings and goes on): each names a file that shows as changed afterwards.
    pub fn switch_noticing(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        let branch = &*self.branch_name(location, branch);
        self.in_write_lock_with_large_files(location, WriteKind::Switch, cancel, progress, |round| {
            crate::native_write::switch_branch_in_round(self, location, branch, progress, cancel, round)
        })
    }

    /// `git switch --create <name>`. C#: `CreateBranchAsync`.
    pub fn create_branch(&self, location: &RepositoryLocation, name: &str) -> Result<()> {
        ensure_branch_name(name)?;
        let name = &*self.new_branch_name(location, name);
        // The branch at HEAD and HEAD on it: no file changes, so nothing can be left half-done.
        self.in_write_lock(location, WriteKind::CreateBranch, &Cancel::new(), None, || {
            crate::native_write::create_branch(self, location, name, &Cancel::new())
        })
    }

    /// `git branch --delete -- <name>`. C#: `DeleteBranchAsync`.
    pub fn delete_branch(&self, location: &RepositoryLocation, name: &str) -> Result<()> {
        let name = &*self.branch_name(location, name);
        self.in_write_lock(location, WriteKind::DeleteBranch, &Cancel::new(), None, || {
            crate::native_write::delete_branch(self, location, name, false, &Cancel::new()).map(drop)
        })
    }

    /// `git worktree add`: a new branch from `start_point`, or an existing `branch`. C#: `AddWorktreeAsync`, both
    /// variants. `cancel` ends it until the files are about to be written; what was made by then goes again.
    pub fn add_worktree(
        &self,
        location: &RepositoryLocation,
        path: &Path,
        branch: &str,
        start_point: Option<&str>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        ensure_branch_name(branch)?;
        crate::native_worktrees::refuse_unmakeable_name(path)?;
        let folder = self.new_folder(location, full_path(path));
        let branch = &*match start_point {
            Some(_) => self.new_branch_name(location, branch),
            None => self.branch_name(location, branch),
        };
        self.in_write_lock_with_large_files(location, WriteKind::AddWorktree, cancel, progress, |round| {
            crate::native_worktrees::add(self, location, &folder, branch, start_point, cancel, round)
        })
    }

    /// `git worktree move`. C#: `MoveWorktreeAsync`.
    pub fn move_worktree(&self, location: &RepositoryLocation, worktree: &Worktree, destination: &Path) -> Result<()> {
        let path = linked_path(worktree)?;
        let destination = self.new_folder(location, full_path(destination));
        self.in_write_lock(location, WriteKind::MoveWorktree, &Cancel::new(), None, || {
            self.refuse_while_getting(Path::new(&path))?;
            self.release_readers(location);
            crate::native_worktrees::relocate(self, location, worktree, &destination)
        })
    }

    /// Where the folder of a worktree is now that is gone from its place: `chosen`, or the folder of its name in it, when
    /// the `.git` file there names this worktree. [`Git::move_worktree`] to it writes only the registration, and so
    /// finishes a move that was stopped halfway. None: `chosen` is another folder, or the worktree is at its place.
    pub fn moved_worktree_folder(
        &self,
        location: &RepositoryLocation,
        worktree: &Worktree,
        chosen: &Path,
    ) -> Result<Option<PathBuf>> {
        linked_path(worktree)?;
        crate::native_worktrees::moved_worktree_folder(self, location, worktree, &full_path(chosen))
    }

    /// `git worktree lock`, with `--reason` when one is given. C#: `LockWorktreeAsync`.
    pub fn lock_worktree(
        &self,
        location: &RepositoryLocation,
        worktree: &Worktree,
        reason: Option<&str>,
    ) -> Result<()> {
        linked_path(worktree)?;
        let reason = reason.filter(|r| !r.trim().is_empty());
        self.in_write_lock(location, WriteKind::LockWorktree, &Cancel::new(), None, || {
            crate::native_worktrees::lock(self, location, worktree, reason)
        })
    }

    /// `git worktree unlock`. C#: `UnlockWorktreeAsync`.
    pub fn unlock_worktree(&self, location: &RepositoryLocation, worktree: &Worktree) -> Result<()> {
        linked_path(worktree)?;
        self.in_write_lock(location, WriteKind::UnlockWorktree, &Cancel::new(), None, || {
            crate::native_worktrees::unlock(self, location, worktree)
        })
    }

    /// `git worktree remove`. C#: `RemoveWorktreeAsync`.
    pub fn remove_worktree(&self, location: &RepositoryLocation, worktree: &Worktree) -> Result<()> {
        self.remove_worktree_with(location, worktree, 0)
    }

    /// `git worktree remove` with `--force` given `force` times (0, 1: a worktree with changes or submodules, 2: also
    /// a locked one). The app asks for 0 only: it explains a worktree with changes instead. While the worktree's folder is
    /// there, `force` also deletes the repositories of its submodules, with commits that are nowhere else: whoever offers
    /// this to a person has to name them first. (When the folder is gone they are kept, whatever `force` says.)
    pub fn remove_worktree_with(&self, location: &RepositoryLocation, worktree: &Worktree, force: u8) -> Result<()> {
        self.remove_worktree_with_cancel(location, worktree, force, &Cancel::new())
    }

    /// The same. `cancel` ends it while it counts what a refusal would name: nothing is deleted then. What has begun to delete
    /// goes on.
    pub fn remove_worktree_with_cancel(
        &self,
        location: &RepositoryLocation,
        worktree: &Worktree,
        force: u8,
        cancel: &Cancel,
    ) -> Result<()> {
        let path = linked_path(worktree)?;
        self.in_write_lock(location, WriteKind::RemoveWorktree, cancel, None, || {
            self.refuse_while_getting(Path::new(&path))?;
            let from = self.checkout_outside(location, worktree)?;
            self.release_readers(location);
            crate::native_worktree_remove::remove(self, &from, worktree, force, cancel)
        })
    }

    /// Whether a removal of this worktree by this engine stopped halfway and left its marker, and HEAD and the entries
    /// of the index are still as it left them: the committed files that are missing are the removal's own. The
    /// removal itself still proves every file that is there.
    pub fn worktree_removal_pending(&self, location: &RepositoryLocation, worktree: &Worktree) -> bool {
        if linked_path(worktree).is_err() {
            return false;
        }
        match self.checkout_outside(location, worktree) {
            Ok(from) => crate::native_worktree_remove::removal_pending(self, &from, worktree),
            Err(_) => false,
        }
    }

    /// The checkout a removal runs from: the open one, unless it is the worktree itself (then another one that is
    /// present, as `relocate_worktree` picks it).
    fn checkout_outside(&self, location: &RepositoryLocation, worktree: &Worktree) -> Result<RepositoryLocation> {
        if !same_text(&text(location.command_directory()), &text(&worktree.path)) {
            return Ok(location.clone());
        }
        let other = self
            .worktrees(location)?
            .into_iter()
            .find(|candidate| candidate.path != worktree.path && !candidate.is_prunable && candidate.path.is_dir())
            .map(|candidate| candidate.path)
            .ok_or_else(|| git_error("Open another checkout before moving or removing this worktree.", -1))?;
        self.open(&other)
    }

    /// The newest commit reachable from `tip` (a full object ID), optionally only when no remote-tracking branch
    /// contains it (`local_only`). C#: `ReadPendingTipAsync`.
    pub fn read_pending_tip(
        &self,
        location: &RepositoryLocation,
        tip: &str,
        local_only: bool,
        cancel: &Cancel,
    ) -> Result<Option<Commit>> {
        crate::held_file::one_answer(location, "the newest commit", || {
            self.read_pending_tip_once(location, tip, local_only, cancel)
        })
    }

    fn read_pending_tip_once(
        &self,
        location: &RepositoryLocation,
        tip: &str,
        local_only: bool,
        cancel: &Cancel,
    ) -> Result<Option<Commit>> {
        ensure_object_id(tip)?;
        cancel.check()?;
        if let Some(found) = crate::native::try_pending_tip(self, location, tip, local_only, cancel)? {
            return Ok(found);
        }
        Err(unsupported_error(
            "read the newest commit not yet published",
            "the commit could not be read here (a replaced or grafted commit, a message in another encoding, or a \
             setting that changes what Git shows)",
        ))
    }

    /// `git rev-list --count <tip> --`. C#: `CountCommitsAsync`.
    pub fn count_commits(&self, location: &RepositoryLocation, tip: &str) -> Result<u64> {
        self.count_commits_cancellable(location, tip, &Cancel::new())
    }

    /// `count_commits`, which ends with `Cancelled` when `cancel` says so.
    pub fn count_commits_cancellable(&self, location: &RepositoryLocation, tip: &str, cancel: &Cancel) -> Result<u64> {
        crate::held_file::one_answer(location, "the number of commits", || {
            self.count_commits_cancellable_once(location, tip, cancel)
        })
    }

    fn count_commits_cancellable_once(&self, location: &RepositoryLocation, tip: &str, cancel: &Cancel) -> Result<u64> {
        ensure_object_id(tip)?;
        if let Some(count) = crate::native::try_count_commits(self, location, tip, cancel)? {
            return Ok(count);
        }
        Err(unsupported_error("count the commits", "the commits could not be counted here"))
    }
}
