//! Submodule writes, each through the superproject's write lock and with Git's progress: initialize (clone and check
//! out the recorded commit), check out the recorded commit again, check out the latest commit of the tracked branch,
//! and copy the URL from `.gitmodules` into the configuration. A transfer can be cancelled while data moves (fetch
//! rules); once Git checks out files the write runs to completion. Port of `GitRepository.SubmoduleUpdate.cs`.

use crate::Git;
use crate::cancel::{Cancel, is_cancelled};
use crate::model::RepositoryLocation;
use crate::process::{RunOptions, full_path};
use crate::repository::require_worktree;
use crate::submodules::submodule_path;
use anyhow::Result;
use std::path::Path;

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

impl Git {
    /// `git submodule update --init --recursive -- <paths>`: registers the submodules, clones them and checks out the
    /// commits the superproject records (and their own submodules). C#: `InitializeSubmodulesAsync`.
    ///
    /// TODO(progress): C# reports Git's progress (`TrackedOperation.Fetch`).
    pub fn initialize_submodules(
        &self,
        checkout: &RepositoryLocation,
        paths: &[String],
        cancel: &Cancel,
    ) -> Result<()> {
        if paths.is_empty() {
            anyhow::bail!("Choose a submodule to initialize.");
        }
        let mut args = strings(&["submodule", "update", "--init", "--recursive", "--progress", "--"]);
        args.extend(paths.iter().cloned());
        self.in_write_lock(checkout, None, || self.run_tracked(&require_worktree(checkout)?, &args, cancel))
    }

    /// `git submodule update --recursive -- <paths>`: checks out the commit the superproject records in each
    /// initialized submodule (every one when `paths` is empty), detached, as after a clone. Git fetches in a submodule
    /// that lacks the commit. Uninitialized submodules are left alone. C#: `CheckOutRecordedSubmodulesAsync`.
    ///
    /// TODO(progress): C# reports Git's progress (`TrackedOperation.Fetch`).
    pub fn check_out_recorded_submodules(
        &self,
        checkout: &RepositoryLocation,
        paths: &[String],
        cancel: &Cancel,
    ) -> Result<()> {
        let mut args = strings(&["submodule", "update", "--recursive", "--progress", "--"]);
        args.extend(paths.iter().cloned());
        self.in_write_lock(checkout, None, || self.run_tracked(&require_worktree(checkout)?, &args, cancel))
    }

    /// `git submodule update --remote -- <path>`: fetches the submodule and checks out the tip of the branch
    /// `.gitmodules` names for it (the remote's HEAD without one), detached. The superproject then shows the submodule
    /// as moved, ready to stage. C#: `CheckOutLatestSubmoduleAsync`.
    ///
    /// TODO(progress): C# reports Git's progress (`TrackedOperation.Fetch`).
    pub fn check_out_latest_submodule(&self, checkout: &RepositoryLocation, path: &str, cancel: &Cancel) -> Result<()> {
        let args = strings(&["submodule", "update", "--remote", "--progress", "--", path]);
        self.in_write_lock(checkout, None, || self.run_tracked(&require_worktree(checkout)?, &args, cancel))
    }

    /// `git submodule sync --recursive -- <path>`: the URL in `.gitmodules` replaces the configured one.
    /// C#: `SyncSubmoduleUrlAsync`.
    pub fn sync_submodule_url(&self, checkout: &RepositoryLocation, path: &str) -> Result<()> {
        self.mutate(checkout, &strings(&["submodule", "sync", "--recursive", "--", path]), true, false, None)
    }

    /// `git submodule add [-b <branch>] -- <url> <path>`: clones the repository into `path` (relative to the checkout,
    /// '/'), records it in `.gitmodules` and stages both. Cancel works while data moves; Git writes `.gitmodules` and
    /// the index only after the clone, so a stopped add removes the folder and the submodule's Git directory it had
    /// made and leaves nothing staged. C#: `AddSubmoduleAsync`.
    ///
    /// TODO(progress): C# reports Git's progress (`TrackedOperation.Fetch`). Stopping Git while it clones comes with
    /// the tracked run (core-sync); the cleanup below runs for any error that is a cancellation.
    pub fn add_submodule(
        &self,
        checkout: &RepositoryLocation,
        url: &str,
        path: &str,
        branch: Option<&str>,
        cancel: &Cancel,
    ) -> Result<()> {
        if url.trim().is_empty() {
            anyhow::bail!("The value cannot be an empty string or composed entirely of whitespace. (Parameter 'url')");
        }
        let relative = submodule_path(path)?;
        self.in_write_lock(checkout, None, || {
            let worktree = require_worktree(checkout)?;
            let folder = full_path(worktree.join(&relative));
            let git_path = format!("modules/{relative}");
            let location = self.run(&worktree, &["rev-parse", "--path-format=absolute", "--git-path", &git_path])?;
            location.ensure_success(&[])?;
            let modules = full_path(location.output.trim());
            let folder_existed = folder.is_dir();
            let modules_existed = modules.is_dir();
            let mut args = strings(&["submodule", "add", "--progress"]);
            if let Some(branch) = branch.filter(|branch| !branch.is_empty()) {
                args.extend(strings(&["-b", branch]));
            }
            args.extend(strings(&["--", url, &relative]));
            match self.run_tracked(&worktree, &args, cancel) {
                Err(error) if is_cancelled(&error) => {
                    if !modules_existed {
                        remove_clone(&modules);
                    }
                    if !folder_existed {
                        remove_clone(&folder);
                    }
                    Err(error)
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
        self.in_write_lock(checkout, None, || {
            let worktree = require_worktree(checkout)?;
            self.run_mutation(&worktree, &strings(&["submodule", "deinit", "--force", "--", &relative]), true, None)?;
            self.run_mutation(&worktree, &strings(&["rm", "--quiet", "--", &relative]), true, None)
        })
    }

    /// C#: `RunTrackedAsync` for a fetch-like operation, as far as the plain runner goes: a write that Git may take
    /// optional locks for. `cancel` is checked before Git starts and when it ends.
    ///
    /// TODO(progress): progress, the phase-aware kill on cancel and `lock_residue` after a stopped Git arrive with
    /// core-sync's tracked run; this is the one place to switch.
    fn run_tracked(&self, directory: &Path, args: &[String], cancel: &Cancel) -> Result<()> {
        cancel.check()?;
        let result = self.run_write(directory, args, &RunOptions::default())?;
        result.ensure_success(&[])
    }
}

/// C#: `RemoveClone(path, existed: false)`: deletes what a stopped clone made, clearing read-only attributes first
/// (Git's object files are read-only) and trying again while another process holds a file.
fn remove_clone(path: &Path) {
    for _ in 0..10 {
        if !path.is_dir() {
            return;
        }
        clear_read_only(path);
        if std::fs::remove_dir_all(path).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

fn clear_read_only(path: &Path) {
    let Ok(entries) = std::fs::read_dir(path) else { return };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            clear_read_only(&entry.path());
        } else if let Ok(metadata) = entry.metadata() {
            let mut permissions = metadata.permissions();
            if permissions.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = std::fs::set_permissions(entry.path(), permissions);
            }
        }
    }
}
