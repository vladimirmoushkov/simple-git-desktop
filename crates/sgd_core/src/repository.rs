//! The local writes and the reads that go with them: port of the members of `GitRepository.cs` that are not
//! network operations (init, stage, unstage, commit, switch, branches, worktrees, pending tip, commit count) and of
//! the plumbing they share (`RunMutationAsync`, `MutateAsync`, `RequireWorktree`, `LinkedPath`).
//!
//! Clone, fetch, pull, push and the remote queries belong to the transport module.

use crate::Git;
use crate::cancel::Cancel;
use crate::model::*;
use crate::parse::{ensure_object_id, refuse_other_operation};
use crate::process::{GitError, GitResult, RunOptions, full_path, git_error, unsupported_error};
use crate::progress::{Progress, TrackedOperation};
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

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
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

/// True when `error` is a `GitError` (C#: `catch (GitException)`).
fn is_git_error(error: &anyhow::Error) -> bool {
    error.downcast_ref::<GitError>().is_some()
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
    /// Runs a write: Git without `GIT_OPTIONAL_LOCKS=0`, and the checks of `RunMutationAsync` (C#: `RunAsync` with
    /// `readOnly: false`).
    pub(crate) fn run_write(&self, directory: &Path, args: &[String], options: &RunOptions) -> Result<GitResult> {
        let options = RunOptions { write: true, ..options.clone() };
        self.run_with(directory, args, &options)
    }

    /// C#: `RunMutationAsync` (without the transport variant): runs a write and requires success.
    pub(crate) fn run_mutation(
        &self,
        directory: &Path,
        args: &[String],
        literal: bool,
        standard_input: Option<&str>,
    ) -> Result<()> {
        let options = RunOptions {
            literal_paths: literal,
            input: standard_input.map(|input| input.as_bytes().to_vec()),
            ..Default::default()
        };
        self.run_write(directory, args, &options)?.ensure_success(&[])
    }

    /// C#: `MutateAsync`: a write under the repository's write lock, in the checkout (`working_tree`) or in the
    /// command directory.
    pub(crate) fn mutate(
        &self,
        location: &RepositoryLocation,
        write: WriteKind,
        args: &[String],
        working_tree: bool,
        literal: bool,
        standard_input: Option<&str>,
    ) -> Result<()> {
        self.in_write_lock(location, write, &Cancel::new(), None, || {
            let directory =
                if working_tree { require_worktree(location)? } else { location.command_directory().clone() };
            self.run_mutation(&directory, args, literal, standard_input)
        })
    }

    /// `git init --initial-branch=main` in `directory`, then opens it. C#: `InitializeAsync`.
    pub fn initialize(&self, directory: &Path) -> Result<RepositoryLocation> {
        if self.is_native() {
            return crate::native_write::init(self, directory, "main");
        }
        let path = full_path(directory);
        let parent = path.parent().map(Path::to_path_buf).unwrap_or_else(|| path.clone());
        let args = vec!["init".to_string(), "--initial-branch=main".to_string(), "--".to_string(), text(&path)];
        self.run_write(&parent, &args, &RunOptions::default())?.ensure_success(&[])?;
        self.open(&path)
    }

    /// `git add -A` for the files (a renamed file's old path too). C#: `StageAsync`. The built-in engine stages in
    /// process (`native_write::staging`).
    pub fn stage(&self, location: &RepositoryLocation, files: &[Change]) -> Result<()> {
        self.stage_cancellable(location, files, &Cancel::new())
    }

    /// `stage`, which the built-in engine stops (nothing staged, no lock left) when `cancel` is cancelled, also while
    /// it works through a large selection. A Git program cannot be stopped half-way: with one, `cancel` only ends the
    /// wait for another write.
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
        if self.is_native() {
            return self.in_write_lock(location, WriteKind::Stage, cancel, None, || {
                crate::native_write::staging::stage(self, location, files, agreed, progress, cancel)
            });
        }
        let selection = file_pathspec(files, false)?;
        self.in_write_lock(location, WriteKind::Stage, cancel, None, || {
            let args = strings(&["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"]);
            self.run_mutation(&require_worktree(location)?, &args, true, Some(&selection))
        })
    }

    /// `git restore --staged` for the files, or `git rm --cached` before the first commit. C#: `UnstageAsync`.
    pub fn unstage(&self, location: &RepositoryLocation, files: &[Change]) -> Result<()> {
        self.unstage_cancellable(location, files, &Cancel::new())
    }

    /// `unstage`, with `cancel` as in [`Git::stage_cancellable`].
    pub fn unstage_cancellable(&self, location: &RepositoryLocation, files: &[Change], cancel: &Cancel) -> Result<()> {
        if self.is_native() {
            return self.in_write_lock(location, WriteKind::Unstage, cancel, None, || {
                crate::native_write::staging::unstage(self, location, files, cancel)
            });
        }
        let selection = file_pathspec(files, true)?;
        self.in_write_lock(location, WriteKind::Unstage, cancel, None, || {
            let tip = self.resolve_tip(location)?;
            let args = if tip.is_none() {
                strings(&["rm", "--cached", "-f", "--pathspec-from-file=-", "--pathspec-file-nul"])
            } else {
                strings(&["restore", "--staged", "--pathspec-from-file=-", "--pathspec-file-nul"])
            };
            self.run_mutation(&require_worktree(location)?, &args, true, Some(&selection))
        })
    }

    /// `git commit --message`, with `default_identity` as `user.name` and `user.email` when it is complete.
    /// C#: `CommitAsync`, both variants.
    ///
    /// `cancel` applies only while waiting for another write to the repository; once Git runs, the commit runs to
    /// completion. With `progress` the commit is a tracked local write (the C# variant with `IProgress`): "Waiting"
    /// is reported first when another write holds the lock, and Git's own messages are kept out of the report.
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
        // The identity travels as environment variables, not as `git -c user.name=…`: a `-c` value keeps every line
        // after a newline as a new configuration entry, so a repository whose own `user.name` holds one could inject
        // configuration (a `core.sshCommand`, say) into this command. The environment cannot.
        let identity_environment: Vec<(String, String)> = match default_identity.filter(|i| i.is_complete()) {
            Some(identity) => [
                ("GIT_AUTHOR_NAME", identity.name.as_str()),
                ("GIT_AUTHOR_EMAIL", identity.email.as_str()),
                ("GIT_COMMITTER_NAME", identity.name.as_str()),
                ("GIT_COMMITTER_EMAIL", identity.email.as_str()),
            ]
            .into_iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
            None => Vec::new(),
        };
        if self.is_native() {
            // In process: `cancel` also ends a hook that is running and stops the commit before its branch moves.
            let request = crate::native_write::CommitRequest {
                message: message.to_string(),
                default_identity: default_identity.cloned(),
            };
            return self.in_write_lock_with_progress(location, WriteKind::Commit, cancel, progress, None, || {
                crate::native_write::commit::commit_with_progress(self, location, &request, seen, progress, cancel)
                    .map(|made| made.notices)
            });
        }
        let args: Vec<String> = ["commit".to_string(), "--message".to_string(), message.to_string()].into();
        self.in_write_lock_with_progress(location, WriteKind::Commit, cancel, progress, None, || {
            seen.map_or(Ok(()), |seen| refuse_other_operation(&location.git_directory, seen))?;
            self.run_local_write(location, &require_worktree(location)?, &args, progress, &identity_environment)
                .map(|()| Vec::new())
        })
    }

    /// `git switch -- <branch>`. C#: `SwitchAsync`, both variants; `cancel` applies only while waiting for another
    /// write. With `progress` Git runs with `--progress` and reports "Updating files" (a local write: the reports
    /// say that it cannot be cancelled).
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
    /// The errors are those of the switch, and each means that nothing was changed. With Git the answer
    /// is false: it downloads during the switch.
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
        if !self.is_native() {
            return Ok(false);
        }
        let branch = &*self.branch_name(location, branch);
        let mut looks = 0;
        self.in_write_lock_with_large_files(location, WriteKind::Switch, cancel, progress, |round| {
            looks += 1;
            crate::native_write::large_files_for_switch(self, location, branch, and_proves, cancel, round)
        })?;
        Ok(looks > 1)
    }

    /// As `switch`; also returns the notices of files the built-in engine could not write as the branch has them (Git
    /// prints them as warnings and goes on): each names a file that shows as changed afterwards. Empty with Git.
    pub fn switch_noticing(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        if self.is_native() {
            let branch = &*self.branch_name(location, branch);
            return self.in_write_lock_with_large_files(location, WriteKind::Switch, cancel, progress, |round| {
                crate::native_write::switch_branch_in_round(self, location, branch, progress, cancel, round)
            });
        }
        let mut args = strings(&["switch"]);
        if progress.is_some() {
            args.push("--progress".into());
        }
        args.extend(strings(&["--", branch]));
        self.in_write_lock_with_progress(location, WriteKind::Switch, cancel, progress, None, || {
            self.run_local_write(location, &require_worktree(location)?, &args, progress, &[])
        })
        .map(|()| Vec::new())
    }

    /// A write of the local operations (switch, merge, commit, add worktree) in `directory`, inside the write lock:
    /// without `progress` the plain write (C#: `RunMutationAsync`), with it the tracked run of
    /// `TrackedOperation.Local` (C#: `RunTrackedAsync` with `CancellationToken.None`, so nothing stops Git once it
    /// runs).
    pub(crate) fn run_local_write(
        &self,
        location: &RepositoryLocation,
        directory: &Path,
        args: &[String],
        progress: Option<&dyn Fn(Progress)>,
        environment: &[(String, String)],
    ) -> Result<()> {
        match progress {
            None => {
                let options = RunOptions { environment: environment.to_vec(), ..Default::default() };
                self.run_write(directory, args, &options)?.ensure_success(&[])
            }
            Some(_) => self.run_tracked_command(
                location,
                directory,
                args,
                TrackedOperation::Local,
                progress,
                None,
                None,
                environment,
            ),
        }
    }

    /// `git switch --create <name>`. C#: `CreateBranchAsync`.
    pub fn create_branch(&self, location: &RepositoryLocation, name: &str) -> Result<()> {
        ensure_branch_name(name)?;
        if self.is_native() {
            let name = &*self.new_branch_name(location, name);
            // The branch at HEAD and HEAD on it: no file changes, so nothing can be left half-done.
            return self.in_write_lock(location, WriteKind::CreateBranch, &Cancel::new(), None, || {
                crate::native_write::create_branch(self, location, name, &Cancel::new())
            });
        }
        self.mutate(location, WriteKind::CreateBranch, &strings(&["switch", "--create", name]), true, false, None)
    }

    /// `git branch --delete -- <name>`. C#: `DeleteBranchAsync`.
    pub fn delete_branch(&self, location: &RepositoryLocation, name: &str) -> Result<()> {
        if self.is_native() {
            let name = &*self.branch_name(location, name);
            return self.in_write_lock(location, WriteKind::DeleteBranch, &Cancel::new(), None, || {
                crate::native_write::delete_branch(self, location, name, false, &Cancel::new()).map(drop)
            });
        }
        self.mutate(
            location,
            WriteKind::DeleteBranch,
            &strings(&["branch", "--delete", "--", name]),
            false,
            false,
            None,
        )
    }

    /// `git worktree add`: a new branch from `start_point`, or an existing `branch`. C#: `AddWorktreeAsync`, both
    /// variants; `cancel` applies only while waiting for another write.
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
        if self.is_native() {
            crate::native_worktrees::refuse_unmakeable_name(path)?;
            let folder = self.new_folder(location, full_path(path));
            let branch = &*match start_point {
                Some(_) => self.new_branch_name(location, branch),
                None => self.branch_name(location, branch),
            };
            return self.in_write_lock_with_large_files(location, WriteKind::AddWorktree, cancel, progress, |round| {
                crate::native_worktrees::add(self, location, &folder, branch, start_point, cancel, round)
            });
        }
        let path = text(&full_path(path));
        let args = match start_point {
            Some(start) => strings(&["worktree", "add", "-b", branch, "--", &path, start]),
            None => strings(&["worktree", "add", "--", &path, branch]),
        };
        self.in_write_lock_with_progress(location, WriteKind::AddWorktree, cancel, progress, None, || {
            self.run_local_write(location, location.command_directory(), &args, progress, &[])
        })
    }

    /// `git worktree move`. C#: `MoveWorktreeAsync`.
    pub fn move_worktree(&self, location: &RepositoryLocation, worktree: &Worktree, destination: &Path) -> Result<()> {
        if self.is_native() {
            let path = linked_path(worktree)?;
            let destination = self.new_folder(location, full_path(destination));
            return self.in_write_lock(location, WriteKind::MoveWorktree, &Cancel::new(), None, || {
                self.refuse_while_getting(Path::new(&path))?;
                self.release_readers(location);
                crate::native_worktrees::relocate(self, location, worktree, &destination)
            });
        }
        let args = strings(&["worktree", "move", "--", &linked_path(worktree)?, &text(&full_path(destination))]);
        self.relocate_worktree(location, WriteKind::MoveWorktree, worktree, &args, false)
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
        if !self.is_native() {
            return Ok(None);
        }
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
        let path = linked_path(worktree)?;
        if self.is_native() {
            let reason = reason.filter(|r| !r.trim().is_empty());
            return self.in_write_lock(location, WriteKind::LockWorktree, &Cancel::new(), None, || {
                crate::native_worktrees::lock(self, location, worktree, reason)
            });
        }
        let args = match reason.filter(|r| !r.trim().is_empty()) {
            None => strings(&["worktree", "lock", "--", &path]),
            Some(reason) => strings(&["worktree", "lock", "--reason", reason, "--", &path]),
        };
        self.mutate(location, WriteKind::LockWorktree, &args, false, false, None)
    }

    /// `git worktree unlock`. C#: `UnlockWorktreeAsync`.
    pub fn unlock_worktree(&self, location: &RepositoryLocation, worktree: &Worktree) -> Result<()> {
        if self.is_native() {
            linked_path(worktree)?;
            return self.in_write_lock(location, WriteKind::UnlockWorktree, &Cancel::new(), None, || {
                crate::native_worktrees::unlock(self, location, worktree)
            });
        }
        let args = strings(&["worktree", "unlock", "--", &linked_path(worktree)?]);
        self.mutate(location, WriteKind::UnlockWorktree, &args, false, false, None)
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
        if self.is_native() {
            return self.in_write_lock(location, WriteKind::RemoveWorktree, cancel, None, || {
                self.refuse_while_getting(Path::new(&path))?;
                let from = self.checkout_outside(location, worktree)?;
                self.release_readers(location);
                crate::native_worktree_remove::remove(self, &from, worktree, force, cancel)
            });
        }
        let mut args = strings(&["worktree", "remove"]);
        for _ in 0..force.min(2) {
            args.push("--force".to_string());
        }
        args.push("--".to_string());
        args.push(path);
        self.relocate_worktree(location, WriteKind::RemoveWorktree, worktree, &args, true)
    }

    /// Whether a removal of this worktree by this engine stopped halfway and left its marker, and HEAD and the entries
    /// of the index are still as it left them: the committed files that are missing are the removal's own. The
    /// removal itself still proves every file that is there. Always `false` for the command route.
    pub fn worktree_removal_pending(&self, location: &RepositoryLocation, worktree: &Worktree) -> bool {
        if !self.is_native() || linked_path(worktree).is_err() {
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

    /// C#: `RelocateWorktreeAsync`: a move or removal runs from another checkout when the open one is the worktree
    /// itself.
    fn relocate_worktree(
        &self,
        location: &RepositoryLocation,
        write: WriteKind,
        worktree: &Worktree,
        args: &[String],
        removes: bool,
    ) -> Result<()> {
        self.in_write_lock(location, write, &Cancel::new(), None, || {
            let mut directory = location.command_directory().clone();
            if same_text(&text(&directory), &text(&worktree.path)) {
                let candidates = self.worktrees(location)?;
                directory = candidates
                    .into_iter()
                    .find(|candidate| {
                        candidate.path != worktree.path && !candidate.is_prunable && candidate.path.is_dir()
                    })
                    .map(|candidate| candidate.path)
                    .ok_or_else(|| git_error("Open another checkout before moving or removing this worktree.", -1))?;
            }
            // Where Git keeps this worktree's entry (<common>/worktrees/<id>), read while the worktree still exists.
            let entry = if removes { worktree_entry_directory(location, worktree) } else { None };
            // On Windows a running file monitor daemon may keep the worktree's folder busy.
            self.stop_file_monitor(&worktree.path);
            match self.run_mutation(&directory, args, false, None) {
                Err(error) if is_git_error(&error) && entry.is_some() && !worktree.path.exists() => {
                    // Git deletes the working folder first and the worktree's entry under .git/worktrees second. On
                    // Windows the second step fails ("failed to delete ...: Permission denied") while a read that was
                    // running when the write began still has a file of that entry open. The folder is gone, so the
                    // removal cannot be undone: it is finished here instead of leaving a half-removed worktree.
                    if self.finish_worktree_removal(location, &directory, worktree, entry.as_deref().unwrap()) {
                        Ok(())
                    } else {
                        Err(error)
                    }
                }
                other => other,
            }
        })
    }

    /// Finishes a removal whose working folder is already deleted, as Git's own second step would: deletes this
    /// worktree's entry folder (and the `worktrees` folder when it is left empty), again after a short wait while a
    /// reader still holds a file in it (about two seconds at most). Only this worktree's entry is touched: no
    /// repository-wide prune, which would also drop worktrees whose folder is merely unavailable. True when the entry
    /// is gone, or when it could not be deleted yet but Git no longer lists the worktree (Git prunes the rest later).
    /// C#: `FinishWorktreeRemovalAsync`.
    fn finish_worktree_removal(
        &self,
        location: &RepositoryLocation,
        directory: &Path,
        worktree: &Worktree,
        entry: &Path,
    ) -> bool {
        for attempt in 0..10 {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            self.release_readers(location);
            let attempted = (|| -> std::io::Result<()> {
                if entry.is_dir() {
                    std::fs::remove_dir_all(entry)?;
                }
                if let Some(parent) = entry.parent()
                    && parent.is_dir()
                    && std::fs::read_dir(parent)?.next().is_none()
                {
                    std::fs::remove_dir(parent)?;
                }
                Ok(())
            })();
            if attempted.is_ok() {
                return true;
            }
            // Still held: wait and try again.
        }
        let Ok(listed) = self.run(directory, &["worktree", "list", "--porcelain", "-z"]) else { return false };
        let wanted = text(&full_path(&worktree.path));
        listed.exit_code == 0
            && !listed.output.split('\0').any(|item| {
                item.strip_prefix("worktree ").is_some_and(|path| same_text(&text(&full_path(path)), &wanted))
            })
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
        crate::held_file::one_answer(self, location, "the newest commit", || {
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
            self.used("pending_tip", true);
            return Ok(found);
        }
        self.used("pending_tip", false);
        self.no_command_route("read the newest commit not yet published", || {
            "the commit could not be read here (a replaced or grafted commit, a message in another encoding, or a \
             setting that changes what Git shows)"
                .to_string()
        })?;
        let mut args = strings(&[
            "log",
            "--max-count=1",
            "-z",
            "--no-notes",
            "--format=%H%x00%P%x00%an%x00%aI%x00%s",
            "--encoding=UTF-8",
            tip,
        ]);
        if local_only {
            args.extend(strings(&["--not", "--remotes"]));
        }
        args.push("--".into());
        let options = RunOptions { cancel: Some(cancel.clone()), ..Default::default() };
        let result = self.run_with(location.command_directory(), &args, &options)?;
        cancel.check()?;
        result.ensure_success(&[])?;
        let fields: Vec<&str> = result.output.split('\0').collect();
        Ok((fields.len() >= 5).then(|| Commit {
            id: fields[0].to_string(),
            parents: fields[1].split(' ').filter(|p| !p.is_empty()).map(str::to_string).collect(),
            author: fields[2].to_string(),
            date: fields[3].to_string(),
            subject: fields[4].to_string(),
        }))
    }

    /// `git rev-list --count <tip> --`. C#: `CountCommitsAsync`.
    pub fn count_commits(&self, location: &RepositoryLocation, tip: &str) -> Result<u64> {
        self.count_commits_cancellable(location, tip, &Cancel::new())
    }

    /// `count_commits`, which ends with `Cancelled` when `cancel` says so.
    pub fn count_commits_cancellable(&self, location: &RepositoryLocation, tip: &str, cancel: &Cancel) -> Result<u64> {
        crate::held_file::one_answer(self, location, "the number of commits", || {
            self.count_commits_cancellable_once(location, tip, cancel)
        })
    }

    fn count_commits_cancellable_once(&self, location: &RepositoryLocation, tip: &str, cancel: &Cancel) -> Result<u64> {
        ensure_object_id(tip)?;
        if let Some(count) = crate::native::try_count_commits(self, location, tip, cancel)? {
            self.used("count_commits", true);
            return Ok(count);
        }
        self.used("count_commits", false);
        self.no_command_route("count the commits", || "the commits could not be counted here".to_string())?;
        let result = self.run(location.command_directory(), &["rev-list", "--count", tip, "--"])?;
        result.ensure_success(&[])?;
        result.output.trim().parse::<u64>().map_err(|_| git_error("Git returned an unexpected commit count.", -1))
    }
}

/// The folder of a linked worktree's entry in the repository, from the worktree's `.git` file
/// ("gitdir: .../worktrees/<id>"). None unless it is a direct child of the repository's `worktrees` folder.
/// C#: `WorktreeEntryDirectory`.
fn worktree_entry_directory(location: &RepositoryLocation, worktree: &Worktree) -> Option<PathBuf> {
    let pointer = std::fs::read_to_string(worktree.path.join(".git")).ok()?;
    let pointer = pointer.trim();
    let rest = pointer.strip_prefix("gitdir:")?;
    let entry = full_path(worktree.path.join(rest.trim()));
    let entry = PathBuf::from(text(&entry).trim_end_matches(['\\', '/']));
    let parent = full_path(location.common_directory.join("worktrees"));
    let parent = PathBuf::from(text(&parent).trim_end_matches(['\\', '/']));
    let entry_parent = entry.parent()?;
    same_text(&text(entry_parent), &text(&parent)).then_some(entry)
}
