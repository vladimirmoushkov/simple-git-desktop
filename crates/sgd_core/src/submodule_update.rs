//! Submodule writes, each through the superproject's write lock and with Git's progress: initialize (clone and check
//! out the recorded commit), check out the recorded commit again, check out the latest commit of the tracked branch,
//! and copy the URL from `.gitmodules` into the configuration. A transfer can be cancelled while data moves (fetch
//! rules); once Git checks out files the write runs to completion. Port of `GitRepository.SubmoduleUpdate.cs`.

use crate::Git;
use crate::cancel::{Cancel, invalid_argument, is_cancelled};
use crate::model::RepositoryLocation;
use crate::process::{full_path, git_error};
use crate::progress::{Progress, TrackedOperation};
use crate::repository::{ensure_branch_name, require_worktree};
use crate::submodules::submodule_path;
use anyhow::Result;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

/// THE switch for the submodule writes of the built-in engine (T7b): they are not reviewed yet, and some of them write into
/// folders that already hold files (which waits for the worktree guard). While it is off, Initialize, Check out recorded,
/// Check out latest, Sync URL and Add refuse in native mode by name, before anything is looked at or written. Remove it, and
/// `allow_unreviewed_submodule_writes`, when T7b passes its review. The engine code and its tests (which turn it on) stay.
static UNREVIEWED_SUBMODULE_WRITES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tests only: lets the built-in engine do the submodule writes that the switch above refuses.
#[doc(hidden)]
pub fn allow_unreviewed_submodule_writes(allowed: bool) {
    UNREVIEWED_SUBMODULE_WRITES.store(allowed, std::sync::atomic::Ordering::SeqCst);
}

impl Git {
    /// In native mode: refuses `what` while the submodule writes are switched off.
    fn refuse_unreviewed_submodule_write(&self, what: &str) -> Result<()> {
        if self.is_native() && !UNREVIEWED_SUBMODULE_WRITES.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::process::unsupported_error(
                what.to_string(),
                "this part of Git is not built into Simple Git Desktop yet",
            ));
        }
        Ok(())
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

impl Git {
    /// `git submodule update --init --recursive -- <paths>`: registers the submodules, clones them and checks out the
    /// commits the superproject records (and their own submodules). C#: `InitializeSubmodulesAsync`.
    pub fn initialize_submodules(
        &self,
        checkout: &RepositoryLocation,
        paths: &[String],
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        if paths.is_empty() {
            return Err(invalid_argument("Choose a submodule to initialize."));
        }
        self.refuse_unreviewed_submodule_write("initialize a submodule")?;
        let mut args = strings(&["submodule", "update", "--init", "--recursive", "--progress", "--"]);
        args.extend(paths.iter().cloned());
        self.in_write_lock_with_progress(checkout, cancel, progress, None, || {
            if self.is_native() {
                return self.native_update_submodules(checkout, paths, true, progress, cancel);
            }
            self.run_tracked(checkout, &require_worktree(checkout)?, &args, progress, cancel)
        })
    }

    /// `git submodule update --recursive -- <paths>`: checks out the commit the superproject records in each
    /// initialized submodule (every one when `paths` is empty), detached, as after a clone. Git fetches in a submodule
    /// that lacks the commit. Uninitialized submodules are left alone. C#: `CheckOutRecordedSubmodulesAsync`.
    pub fn check_out_recorded_submodules(
        &self,
        checkout: &RepositoryLocation,
        paths: &[String],
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        self.refuse_unreviewed_submodule_write("check out the recorded commit of a submodule")?;
        let mut args = strings(&["submodule", "update", "--recursive", "--progress", "--"]);
        args.extend(paths.iter().cloned());
        self.in_write_lock_with_progress(checkout, cancel, progress, None, || {
            if self.is_native() {
                return self.native_update_submodules(checkout, paths, false, progress, cancel);
            }
            self.run_tracked(checkout, &require_worktree(checkout)?, &args, progress, cancel)
        })
    }

    /// `git submodule update --remote -- <path>`: fetches the submodule and checks out the tip of the branch
    /// `.gitmodules` names for it (the remote's HEAD without one), detached. The superproject then shows the submodule
    /// as moved, ready to stage. C#: `CheckOutLatestSubmoduleAsync`.
    pub fn check_out_latest_submodule(
        &self,
        checkout: &RepositoryLocation,
        path: &str,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        self.refuse_unreviewed_submodule_write("check out the latest commit of a submodule")?;
        let args = strings(&["submodule", "update", "--remote", "--progress", "--", path]);
        self.in_write_lock_with_progress(checkout, cancel, progress, None, || {
            if self.is_native() {
                return self.native_update_remote(checkout, path, progress, cancel);
            }
            self.run_tracked(checkout, &require_worktree(checkout)?, &args, progress, cancel)
        })
    }

    /// `git submodule sync --recursive -- <path>`: the URL in `.gitmodules` replaces the configured one.
    /// C#: `SyncSubmoduleUrlAsync`.
    pub fn sync_submodule_url(&self, checkout: &RepositoryLocation, path: &str) -> Result<()> {
        self.refuse_unreviewed_submodule_write("copy the address of a submodule")?;
        if self.is_native() {
            return self.in_write_lock(checkout, &Cancel::new(), None, || self.native_sync_submodule(checkout, path));
        }
        self.mutate(checkout, &strings(&["submodule", "sync", "--recursive", "--", path]), true, false, None)
    }

    /// `git submodule add [-b <branch>] -- <url> <path>`: clones the repository into `path` (relative to the checkout,
    /// '/'), records it in `.gitmodules` and stages both. Cancel works while data moves, before Git stages anything.
    /// Unlike C#'s `AddSubmoduleAsync`, only newly created empty directories can be removed after cancellation.
    /// A concurrent writer may have put files in either the checkout or its Git directory during the transfer.
    pub fn add_submodule(
        &self,
        checkout: &RepositoryLocation,
        url: &str,
        path: &str,
        branch: Option<&str>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        if url.trim().is_empty() {
            return Err(invalid_argument(
                "The value cannot be an empty string or composed entirely of whitespace. (Parameter 'url')",
            ));
        }
        let relative = submodule_path(path)?;
        self.refuse_unreviewed_submodule_write("add a submodule")?;
        self.in_write_lock_with_progress(checkout, cancel, progress, None, || {
            if self.is_native() {
                if let Some(branch) = branch.filter(|branch| !branch.is_empty()) {
                    ensure_branch_name(branch)?;
                }
                let branch = branch.filter(|branch| !branch.is_empty());
                return self.native_add_submodule(checkout, url, &relative, branch, progress, cancel);
            }
            let worktree = require_worktree(checkout)?;
            let folder = full_path(worktree.join(&relative));
            let git_path = format!("modules/{relative}");
            let location = self.run(&worktree, &["rev-parse", "--path-format=absolute", "--git-path", &git_path])?;
            location.ensure_success(&[])?;
            let modules = full_path(location.output.trim());
            let destinations = [folder.as_path(), modules.as_path()].map(|path| (path, missing(path)));
            let mut args = strings(&["submodule", "add", "--progress"]);
            if let Some(branch) = branch.filter(|branch| !branch.is_empty()) {
                // The name sits before the `--`, where Git parses options.
                ensure_branch_name(branch)?;
                args.extend(strings(&["-b", branch]));
            }
            args.extend(strings(&["--", url, &relative]));
            match self.run_tracked(checkout, &worktree, &args, progress, cancel) {
                Err(error) if is_cancelled(&error) => {
                    let remaining: Vec<_> = destinations
                        .into_iter()
                        .filter(|&(path, was_missing)| needs_review_after_cancel(path, was_missing))
                        .map(|(path, _)| path.display().to_string())
                        .collect();
                    if remaining.is_empty() {
                        return Err(error);
                    }
                    // As for leftover Git locks, the status row must show the problem and offer Details
                    // instead of reducing the error to the generic Cancelled notice.
                    let paths = remaining.join("\n");
                    Err(git_error(
                        format!("Submodule add cancelled. Review these paths before retrying.\n\n{paths}"),
                        -1,
                    ))
                }
                other => other,
            }
        })
    }

    /// Removes a submodule from the superproject: `git submodule deinit --force` (its checkout is emptied, changes
    /// inside it are discarded), then `git rm` (the gitlink and its `.gitmodules` section, staged). Git keeps the
    /// submodule's own repository under `.git/modules`, so its commits stay. C#: `RemoveSubmoduleAsync`.
    pub fn remove_submodule(&self, checkout: &RepositoryLocation, path: &str) -> Result<()> {
        let relative = submodule_path(path)?;
        self.in_write_lock(checkout, &Cancel::new(), None, || {
            let worktree = require_worktree(checkout)?;
            self.run_mutation(&worktree, &strings(&["submodule", "deinit", "--force", "--", &relative]), true, None)?;
            self.run_mutation(&worktree, &strings(&["rm", "--quiet", "--", &relative]), true, None)
        })
    }

    /// C#: `RunTrackedAsync` for a fetch-like operation: progress, and a cancellation that stops Git while data moves
    /// (the tracked run decides phase by phase).
    fn run_tracked(
        &self,
        location: &RepositoryLocation,
        directory: &Path,
        args: &[String],
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        self.run_tracked_command(location, directory, args, TrackedOperation::Fetch, progress, Some(cancel), None, &[])
    }
}

fn missing(path: &Path) -> bool {
    path.symlink_metadata().is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

/// A missing path is safe to retry. An empty folder that the user supplied must stay in place.
/// Only `remove_dir` can decide atomically that a new directory is still empty. Never recursively
/// delete either public path, clear read-only flags, or treat a failed metadata read as absence.
fn needs_review_after_cancel(path: &Path, was_missing: bool) -> bool {
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) => return error.kind() != ErrorKind::NotFound,
    };
    if !metadata.is_dir() {
        return true;
    }
    if was_missing {
        return fs::remove_dir(path).is_err_and(|error| error.kind() != ErrorKind::NotFound);
    }
    !fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_add_preserves_pre_existing_empty_folders() {
        let root = std::env::temp_dir().join(format!("simplegit-add-{}", crate::revisions::unique_name()));
        fs::create_dir(&root).unwrap();
        let supplied = root.join("supplied");
        let created = root.join("created");
        fs::create_dir(&supplied).unwrap();
        let before = [supplied.as_path(), created.as_path()].map(|path| (path, missing(path)));
        fs::create_dir(&created).unwrap();

        for (path, was_missing) in before {
            assert!(!needs_review_after_cancel(path, was_missing));
        }
        assert!(supplied.is_dir());
        assert!(!created.exists());
        fs::remove_dir(supplied).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
