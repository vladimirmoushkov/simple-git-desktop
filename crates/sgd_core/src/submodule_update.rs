//! Submodule writes, each through the superproject's write lock and with Git's progress: initialize (clone and check
//! out the recorded commit), check out the recorded commit again, check out the latest commit of the tracked branch,
//! and copy the URL from `.gitmodules` into the configuration. A transfer can be cancelled while data moves (fetch
//! rules); once Git checks out files the write runs to completion. Port of `GitRepository.SubmoduleUpdate.cs`.

use crate::Git;
use crate::cancel::{Cancel, invalid_argument};
use crate::model::RepositoryLocation;
use crate::progress::Progress;
use crate::repository::ensure_branch_name;
use crate::submodules::submodule_path;
use crate::write_guard::WriteKind;
use anyhow::Result;

impl Git {
    /// `git submodule update --init --recursive -- <paths>`: registers the submodules, clones them and checks out the
    /// commits the superproject records (and their own submodules). The answer is what the person should
    /// know afterwards: the names that a clone left out because no reference can have them. C#: `InitializeSubmodulesAsync`.
    pub fn initialize_submodules(
        &self,
        checkout: &RepositoryLocation,
        paths: &[String],
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        if paths.is_empty() {
            return Err(invalid_argument("Choose a submodule to initialize."));
        }
        self.in_write_lock_with_progress(checkout, WriteKind::InitializeSubmodules, cancel, progress, None, || {
            self.native_update_submodules(checkout, paths, true, progress, cancel)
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
    ) -> Result<Vec<String>> {
        self.in_write_lock_with_progress(
            checkout,
            WriteKind::CheckOutRecordedSubmodules,
            cancel,
            progress,
            None,
            || self.native_update_submodules(checkout, paths, false, progress, cancel),
        )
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
    ) -> Result<Vec<String>> {
        self.in_write_lock_with_progress(checkout, WriteKind::CheckOutLatestSubmodule, cancel, progress, None, || {
            self.native_update_remote(checkout, path, progress, cancel)
        })
    }

    /// `git submodule sync --recursive -- <path>`: the URL in `.gitmodules` replaces the configured one.
    /// C#: `SyncSubmoduleUrlAsync`.
    pub fn sync_submodule_url(&self, checkout: &RepositoryLocation, path: &str) -> Result<()> {
        self.in_write_lock(checkout, WriteKind::SyncSubmoduleUrl, &Cancel::new(), None, || {
            self.native_sync_submodule(checkout, path)
        })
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
    ) -> Result<Vec<String>> {
        if url.trim().is_empty() {
            return Err(invalid_argument(
                "The value cannot be an empty string or composed entirely of whitespace. (Parameter 'url')",
            ));
        }
        let relative = submodule_path(path)?;
        self.in_write_lock_with_progress(checkout, WriteKind::AddSubmodule, cancel, progress, None, || {
            if let Some(branch) = branch.filter(|branch| !branch.is_empty()) {
                ensure_branch_name(branch)?;
            }
            let branch = branch.filter(|branch| !branch.is_empty());
            self.native_add_submodule(checkout, url, &relative, branch, progress, cancel)
        })
    }

    /// Removes a submodule from the superproject: `git submodule deinit --force` (its checkout is emptied, changes
    /// inside it are discarded), then `git rm` (the gitlink and its `.gitmodules` section, staged). Git keeps the
    /// submodule's own repository under `.git/modules`, so its commits stay. C#: `RemoveSubmoduleAsync`.
    /// `confirmed` is what the person agreed to lose (`lost_with_submodule`): the built-in engine refuses when another file
    /// would be lost by now, or one of these was written again. The answer is what the person should know afterwards (a folder that could not
    /// be deleted, for example).
    pub fn remove_submodule(
        &self,
        checkout: &RepositoryLocation,
        path: &str,
        confirmed: &crate::LostWithSubmodule,
    ) -> Result<Vec<String>> {
        let relative = submodule_path(path)?;
        self.in_write_lock(checkout, WriteKind::RemoveSubmodule, &Cancel::new(), None, || {
            self.native_remove_submodule(checkout, &relative, confirmed)
        })
    }
}
