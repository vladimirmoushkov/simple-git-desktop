//! The checkout and repository reads of `Git`: open, status, tip, worktrees, branches and the configured identity.
//! Split out of `lib.rs` without a change of behaviour; the C# files are named on each method.

use crate::Git;
use crate::errors::{Decline, busy_error, unsupported, unsupported_error};
use crate::model::*;
use crate::native;
use crate::paths::full_path;
use anyhow::Result;
use std::path::Path;

/// Runs `read` again, after a growing pause, while it declines for a transient reason (another writer changed the
/// repository under it): at most three more times. A decline that is not transient, and the last transient one, are
/// returned.
pub(crate) fn read_with_retries<T>(
    mut read: impl FnMut() -> Result<T, Decline>,
    pause: std::time::Duration,
) -> Result<T, Decline> {
    let mut retries = 0;
    loop {
        match read() {
            Err(decline) if decline.is_transient() && retries < 3 => {
                retries += 1;
                std::thread::sleep(pause * retries);
            }
            other => return other,
        }
    }
}

/// What a status is read for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum For {
    /// It is shown. The trees that the index remembers are believed, as `git status` believes them.
    Showing,
    /// A write or a removal depends on it: every folder of the index is compared with HEAD.
    Deciding,
}

impl For {
    /// Those who ask at the same time share one scan (`scan_gate`), never one of the other kind.
    fn scan_key(self, location: &RepositoryLocation) -> String {
        let folder = location.git_directory.to_string_lossy();
        // (no path has this character)
        if self == For::Showing { format!("{folder}\0shown") } else { folder.into_owned() }
    }
}

impl Git {
    /// C#: `GitRepository.OpenAsync` (rev-parse) gives the checkout's location.
    /// What `git rev-parse` says of the folder (`native_open`).
    pub fn open(&self, path: &Path) -> Result<RepositoryLocation> {
        let locate = || full_path(path).ancestors().find_map(crate::layout::locate);
        let opened = crate::held_file::one_read(locate, || crate::native_open::open(self, path));
        let location = opened.map_err(|error| match locate() {
            Some(location) => crate::held_file::told(&location, error),
            None => error,
        })?;
        Ok(location)
    }

    /// C#: `ReadWorkspaceStatusAsync` (porcelain v2 with branch headers). `Change` order is Git's.
    ///
    /// This is the one to ask before a write or a removal. It compares every folder of the index with HEAD and believes no tree
    /// that the index remembers: with a wrong one a worktree with a staged change would look clean, and be deleted
    /// (`what_decides_about_a_worktree_a_stash_and_a_switch_sees_what_is_staged`). What is only shown takes
    /// [`status_or_refusal`](Self::status_or_refusal) or [`status_since_or_refusal`](Self::status_since_or_refusal).
    pub fn status(&self, location: &RepositoryLocation) -> Result<RepositoryStatus> {
        self.read_status(location, For::Deciding)
    }

    fn read_status(&self, location: &RepositoryLocation, reads: For) -> Result<RepositoryStatus> {
        let read = crate::held_file::one_read(|| Some(location.clone()), || self.status_native(location, reads));
        read.map_err(|error| crate::held_file::told_status(location, error))
    }

    /// `status`, read again only where `journal` (what a watch of the working folder saw since the last call for this
    /// checkout) says something changed; the rest is the last answer's. Anything the journal cannot vouch for (another
    /// index, HEAD or configuration, a lost event, a journal that does not start where the last answer was read) is a
    /// full read, so the answer is always the full read's. `last_status_route` is `"incremental"` when only the
    /// journal's paths were read. A working folder on a network drive or share is always read in full: its change
    /// notifications are not to be trusted (design note `speedup-native`, 3.6).
    pub fn status_since(
        &self,
        location: &RepositoryLocation,
        journal: &crate::WatchJournal,
    ) -> Result<RepositoryStatus> {
        let Some(worktree) = &location.worktree_path else {
            return self.read_status(location, For::Showing);
        };
        let untrusted;
        let journal = if journal.paths.is_some() && crate::speed_up::is_network_path(worktree) {
            untrusted = crate::WatchJournal { paths: None, ..journal.clone() };
            &untrusted
        } else {
            journal
        };
        let route = |incremental: bool| if incremental { "incremental" } else { "native" };
        let ask = || {
            let key = For::Showing.scan_key(location);
            let incremental = std::cell::Cell::new(false);
            let scanned = self.engine().scans.run(&key, |stop| {
                read_with_retries(
                    || native::read_status_since(self, location, journal, stop),
                    std::time::Duration::from_millis(40),
                )
                .map(|(status, only_paths)| {
                    incremental.set(only_paths);
                    status
                })
            });
            match scanned {
                Ok(status) => {
                    self.status_was(route(incremental.get()));
                    Ok(status)
                }
                Err(decline) if decline.is_transient() => Err(busy_error("status", decline.reason().to_string())),
                Err(decline) => Err(unsupported_error("read the status", decline.reason().to_string())),
            }
        };
        let read = crate::held_file::one_read(|| Some(location.clone()), ask);
        read.map_err(|error| crate::held_file::told_status(location, error))
    }

    /// `status`, but a status the built-in engine refuses (`Unsupported`) still opens the checkout: HEAD, the branch,
    /// the upstream and the operation are read without the working folder, and `refused` carries the reason for
    /// Changes to show. Any other failure is returned as it is. It is for what is shown: a folder whose tree the index remembers
    /// is not compared with HEAD again, as in `git status`.
    pub fn status_or_refusal(&self, location: &RepositoryLocation) -> Result<RepositoryStatus> {
        self.or_refusal(location, self.read_status(location, For::Showing))
    }

    /// `status_or_refusal` read with `status_since`: only the journal's paths again when it can vouch for the rest.
    pub fn status_since_or_refusal(
        &self,
        location: &RepositoryLocation,
        journal: &crate::WatchJournal,
    ) -> Result<RepositoryStatus> {
        self.or_refusal(location, self.status_since(location, journal))
    }

    /// For an open whose status stays `Busy` because another program holds the index, packed-refs or the upstream's file: HEAD,
    /// the branch and the upstream, no changes, and the reason in `refused`, as `status_or_refusal` gives it for a status that is
    /// not supported.
    /// `error` itself for every other one: when `HEAD`, its branch or the configuration is held, and when the branch has its commit
    /// only in the held packed-refs, because that would read as a branch without commits.
    pub fn status_without_changes(
        &self,
        location: &RepositoryLocation,
        error: anyhow::Error,
    ) -> Result<RepositoryStatus> {
        use crate::held_file::Held;
        let held = crate::held_file::leaves_the_branch(location, &error);
        let Some(held) = held else { return Err(error) };
        // (the status has waited for it)
        let _wait = crate::held_file::no_wait();
        match native::read_status_basics(self, location, format!("{error:#}"), held != Held::Index) {
            Ok(status) if held == Held::Index || status.head.is_some() => Ok(status),
            _ => Err(error),
        }
    }

    fn or_refusal(&self, location: &RepositoryLocation, read: Result<RepositoryStatus>) -> Result<RepositoryStatus> {
        match read {
            Err(error) if unsupported(&error).is_some() => {
                native::read_status_basics(self, location, format!("{error:#}"), false).map_err(|_| error)
            }
            other => other,
        }
    }

    /// The status, or `Unsupported` with the reason it declined: no answer is guessed.
    fn status_native(&self, location: &RepositoryLocation, reads: For) -> Result<RepositoryStatus> {
        if location.worktree_path.is_none() {
            // A bare repository has no working folder: its status is the tip.
            let head = self.resolve_tip(location)?;
            self.status_was("native");
            return Ok(RepositoryStatus { head, ..Default::default() });
        }
        // a refresh: the buttons follow what another program replaced since the repository was opened
        self.look_for_substituted(&location.common_directory, None);
        // A race with another writer is retried a few times, then reported as `Busy` (try again): a transient
        // state is never "not supported", and the next refresh reads the repository again.
        // One scan per checkout at a time with one waiting: a newer request stops an older scan at its next checkpoint.
        let scanned = self.engine().scans.run(&reads.scan_key(location), |stop| {
            read_with_retries(
                || match reads {
                    For::Showing => native::read_shown_status(self, location, stop),
                    For::Deciding => native::read_status_stoppable(self, location, stop),
                },
                std::time::Duration::from_millis(40),
            )
        });
        match scanned {
            Ok(status) => {
                self.status_was("native");
                Ok(status)
            }
            Err(decline) if decline.is_transient() => Err(busy_error("status", decline.reason().to_string())),
            Err(decline) => Err(unsupported_error("read the status", decline.reason().to_string())),
        }
    }

    /// C#: `ResolveTipAsync`.
    pub fn resolve_tip(&self, location: &RepositoryLocation) -> Result<Option<String>> {
        self.resolve_tip_native(location)
    }

    /// HEAD's commit read in-process: None for an unborn branch.
    fn resolve_tip_native(&self, location: &RepositoryLocation) -> Result<Option<String>> {
        // (the checkout, not the common folder: a linked worktree has a HEAD of its own)
        let lease = self
            .engine()
            .open(self, location.command_directory(), location)
            .ok_or_else(|| unsupported_error("read HEAD", "the repository cannot be opened"))?;
        let repository = lease.repository();
        match repository.head() {
            Ok(head) => match head.peel_to_commit() {
                Ok(commit) => Ok(Some(commit.id().to_string())),
                Err(error) => {
                    Err(unsupported_error("read HEAD", format!("HEAD is not a commit ({})", error.message())))
                }
            },
            Err(error) if error.code() == git2::ErrorCode::UnbornBranch => Ok(None),
            Err(error) => Err(unsupported_error("read HEAD", format!("HEAD cannot be read ({})", error.message()))),
        }
    }

    /// Worktrees for the worktree selector. C#: `ListWorktreesAsync` (`worktree list --porcelain`).
    pub fn worktrees(&self, location: &RepositoryLocation) -> Result<Vec<Worktree>> {
        Ok(self.read_inventory(location, None)?.worktrees.as_ref().clone())
    }

    /// Local branches for the branch selector, with the worktree that has each checked out.
    /// C#: `ListBranchesAsync` / `BranchReference`.
    pub fn branches(&self, location: &RepositoryLocation) -> Result<Vec<BranchReference>> {
        Ok(self.read_inventory(location, None)?.branches.as_ref().clone())
    }

    /// `user.name` / `user.email` as Git resolves them for this checkout (the composer's identity). None when
    /// neither is set. C#: `ReadConfiguredAuthorAsync`.
    pub fn identity(&self, location: &RepositoryLocation) -> Result<Option<Identity>> {
        let identity = self.configured_author(Some(location))?.identity;
        Ok(if identity.name.is_empty() && identity.email.is_empty() { None } else { Some(identity) })
    }
}

#[cfg(test)]
mod for_tests {
    use super::*;

    /// Those who ask while a scan of the same key runs get its answer. A removal must not go by the answer of a refresh.
    #[test]
    fn what_decides_has_a_scan_of_its_own() {
        let at = |folder: &str| RepositoryLocation {
            common_directory: folder.into(),
            git_directory: folder.into(),
            worktree_path: None,
            is_bare: true,
        };
        let keys = ["one", "two"].map(|folder| [For::Showing, For::Deciding].map(|reads| reads.scan_key(&at(folder))));
        let keys = keys.concat();
        assert_eq!(keys.iter().collect::<std::collections::HashSet<_>>().len(), 4, "{keys:?}");
    }
}
