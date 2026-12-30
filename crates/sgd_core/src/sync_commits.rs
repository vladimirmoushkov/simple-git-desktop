//! The commits a sync compares and sends. Port of `GitRepository.SyncCommits.cs`: HEAD and its upstream, the commits
//! a pull brings and a push sends, and when the repository last fetched.

use crate::Git;
use crate::cancel::{Cancel, invalid_argument};
use crate::errors::unsupported_error;
use crate::model::*;
use crate::native::RangeExclude;
use crate::native_write::remote_rules::Upstreams;
use anyhow::Result;
use std::path::Path;
use std::time::SystemTime;

/// Default for the sync ranges: the commits card shows six rows per side (C#: `SyncCommitLimit`).
pub const SYNC_COMMIT_LIMIT: usize = 6;

impl Git {
    /// HEAD and its upstream as commit IDs, what `git rev-parse --verify HEAD^{commit}` and
    /// `git rev-parse --verify @{upstream}^{commit}` return. Read in-process (libgit2 resolves the upstream from
    /// `branch.<name>.remote` and `.merge` through the remote's fetch refspec, as Git does). Cheap, so a caller can check a
    /// cache keyed by the two IDs before it reads anything else.
    pub fn read_sync_tips(&self, location: &RepositoryLocation) -> Result<GitSyncTips> {
        crate::held_file::one_answer(location, "HEAD and its upstream", || self.read_sync_tips_once(location))
    }

    fn read_sync_tips_once(&self, location: &RepositoryLocation) -> Result<GitSyncTips> {
        if let Some(tips) = self.try_read_sync_tips(location) {
            return Ok(tips);
        }
        Err(unsupported_error("read HEAD and its upstream", "the branch, its upstream or HEAD could not be read"))
    }

    /// C#: `TryReadSyncTips`. None where libgit2 cannot answer.
    pub(crate) fn try_read_sync_tips(&self, location: &RepositoryLocation) -> Option<GitSyncTips> {
        let lease = self.engine().open(self, location.command_directory(), location)?;
        let repo = lease.repository();
        let head = match repo.head() {
            Ok(head) => head,
            Err(error) if error.code() == git2::ErrorCode::UnbornBranch => return Some(GitSyncTips::default()),
            Err(_) => return None,
        };
        let tip = head.peel_to_commit().ok()?.id().to_string();
        // A bare repository has no checkout to compare; a detached HEAD has no upstream.
        if location.worktree_path.is_none() || repo.head_detached().ok()? {
            return Some(GitSyncTips { head: Some(tip), upstream: None });
        }
        let config = repo.config().ok()?;
        let ids = crate::object_id::Format::of(repo).ok()?;
        let followed = match Upstreams::of_one(repo, &config, ids).of(head.shorthand().ok()?) {
            Ok(followed) => followed,
            // (the status says why)
            Err(unclear) if unclear.shown().is_some() => None,
            Err(_) => return None,
        };
        let mut commit = None;
        if let Some(name) = followed {
            let mut found = repo.find_reference(&name);
            if found.as_ref().is_err_and(|error| error.class() == git2::ErrorClass::Os) {
                // (an upstream that another program holds for the moment is not a missing one)
                if crate::held_file::hides(repo.commondir(), &name) {
                    return None;
                }
                found = repo.find_reference(&name);
            }
            commit = found.ok().and_then(|found| found.peel_to_commit().ok());
        }
        let upstream = commit.map(|commit| commit.id().to_string());
        Some(GitSyncTips { head: Some(tip), upstream })
    }

    /// What a pull brings: commits on the upstream that HEAD does not contain (`git log HEAD..@{upstream}`), at most
    /// `limit` of them with the exact `count`. The range is read between the IDs of `read_sync_tips`, which the result
    /// names, so a cache keyed by them never holds a range read for other tips. Empty when HEAD is unborn or detached or
    /// the branch has no upstream (or its ref is gone).
    pub fn list_incoming_commits(&self, location: &RepositoryLocation, limit: usize) -> Result<GitCommitRange> {
        self.list_incoming_commits_cancellable(location, limit, &Cancel::new())
    }

    /// `list_incoming_commits`, which ends with `Cancelled` when `cancel` says so.
    pub fn list_incoming_commits_cancellable(
        &self,
        location: &RepositoryLocation,
        limit: usize,
        cancel: &Cancel,
    ) -> Result<GitCommitRange> {
        crate::held_file::one_answer(location, "the commits to sync", || {
            self.list_incoming_commits_cancellable_once(location, limit, cancel)
        })
    }

    fn list_incoming_commits_cancellable_once(
        &self,
        location: &RepositoryLocation,
        limit: usize,
        cancel: &Cancel,
    ) -> Result<GitCommitRange> {
        check_limit(limit)?;
        let tips = self.read_sync_tips(location)?;
        let (Some(head), Some(upstream)) = (tips.head.clone(), tips.upstream.clone()) else {
            return Ok(GitCommitRange { head: tips.head, upstream: tips.upstream, ..Default::default() });
        };
        self.read_range(location, &head, Some(&upstream), (&upstream, RangeExclude::Commit(&head)), limit, cancel)
    }

    /// What a push sends: commits on HEAD that its upstream does not contain (`git log @{upstream}..HEAD`, the set
    /// `list_unpushed_commits` lists by ID), with subject, author and date. Same rules as `list_incoming_commits`.
    pub fn list_outgoing_commits(&self, location: &RepositoryLocation, limit: usize) -> Result<GitCommitRange> {
        self.list_outgoing_commits_cancellable(location, limit, &Cancel::new())
    }

    /// `list_outgoing_commits`, which ends with `Cancelled` when `cancel` says so.
    pub fn list_outgoing_commits_cancellable(
        &self,
        location: &RepositoryLocation,
        limit: usize,
        cancel: &Cancel,
    ) -> Result<GitCommitRange> {
        crate::held_file::one_answer(location, "the commits to sync", || {
            self.list_outgoing_commits_cancellable_once(location, limit, cancel)
        })
    }

    fn list_outgoing_commits_cancellable_once(
        &self,
        location: &RepositoryLocation,
        limit: usize,
        cancel: &Cancel,
    ) -> Result<GitCommitRange> {
        check_limit(limit)?;
        let tips = self.read_sync_tips(location)?;
        let (Some(head), Some(upstream)) = (tips.head.clone(), tips.upstream.clone()) else {
            return Ok(GitCommitRange { head: tips.head, upstream: tips.upstream, ..Default::default() });
        };
        self.read_range(location, &head, Some(&upstream), (&head, RangeExclude::Commit(&upstream)), limit, cancel)
    }

    /// What publishing a branch without an upstream sends that no remote has yet: commits on HEAD that no
    /// remote-tracking branch contains (`git log HEAD --not --remotes`, the rule of the composer's "Not published"
    /// strip). Empty when HEAD is unborn. `upstream` is None.
    pub fn list_unpublished_commits(&self, location: &RepositoryLocation, limit: usize) -> Result<GitCommitRange> {
        self.list_unpublished_commits_cancellable(location, limit, &Cancel::new())
    }

    /// `list_unpublished_commits`, which ends with `Cancelled` when `cancel` says so.
    pub fn list_unpublished_commits_cancellable(
        &self,
        location: &RepositoryLocation,
        limit: usize,
        cancel: &Cancel,
    ) -> Result<GitCommitRange> {
        crate::held_file::one_answer(location, "the commits to sync", || {
            self.list_unpublished_commits_cancellable_once(location, limit, cancel)
        })
    }

    fn list_unpublished_commits_cancellable_once(
        &self,
        location: &RepositoryLocation,
        limit: usize,
        cancel: &Cancel,
    ) -> Result<GitCommitRange> {
        check_limit(limit)?;
        let tips = self.read_sync_tips(location)?;
        let Some(head) = tips.head else { return Ok(GitCommitRange::default()) };
        self.read_range(location, &head, None, (&head, RangeExclude::Remotes), limit, cancel)
    }

    /// Up to `limit` commits of the range, and how many it holds.
    fn read_range(
        &self,
        location: &RepositoryLocation,
        head: &str,
        upstream: Option<&str>,
        (include, exclude): (&str, RangeExclude),
        limit: usize,
        cancel: &Cancel,
    ) -> Result<GitCommitRange> {
        if let Some((commits, count)) = crate::native::try_read_range(self, location, include, exclude, limit, cancel)?
        {
            return Ok(GitCommitRange {
                head: Some(head.to_string()),
                upstream: upstream.map(str::to_string),
                commits,
                count,
            });
        }
        Err(unsupported_error(
            "read the commits of a range",
            "the commits could not be listed here (a replaced or grafted commit, a message in another encoding, or a \
             setting that changes what Git shows)",
        ))
    }

    /// When this repository last fetched: the newest modification time of `FETCH_HEAD` in the common Git directory and in
    /// every linked worktree's Git directory (Git writes it where the fetch ran). None when no fetch has run. File
    /// system only; call it off the UI thread. C#: `ReadLastFetchTime`.
    pub fn read_last_fetch_time(location: &RepositoryLocation) -> Option<SystemTime> {
        let mut newest: Option<SystemTime> = None;
        let mut consider = |file: &Path| {
            // An unreadable entry does not count as a fetch.
            if let Some(time) = std::fs::metadata(file).ok().filter(|m| m.is_file()).and_then(|m| m.modified().ok())
                && newest.is_none_or(|current| time > current)
            {
                newest = Some(time);
            }
        };
        consider(&location.common_directory.join("FETCH_HEAD"));
        consider(&location.git_directory.join("FETCH_HEAD"));
        if let Ok(entries) = std::fs::read_dir(location.common_directory.join("worktrees")) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    consider(&entry.path().join("FETCH_HEAD"));
                }
            }
        }
        newest
    }
}

/// C#: `ArgumentOutOfRangeException.ThrowIfNegativeOrZero(limit)`.
fn check_limit(limit: usize) -> Result<()> {
    if limit == 0 { Err(invalid_argument("limit must be greater than zero.")) } else { Ok(()) }
}

#[cfg(all(test, unix))]
mod held_tests {
    use super::*;
    use crate::index_tests::common;
    use std::os::unix::fs::PermissionsExt;

    /// Everything that History and the sync card ask, in words.
    fn answers(git: &Git, location: &RepositoryLocation, id: &str) -> Vec<(&'static str, Result<String>)> {
        fn said<T: std::fmt::Debug>(answer: Result<T>) -> Result<String> {
            answer.map(|answer| format!("{answer:?}"))
        }
        let head = "main";
        vec![
            ("tips", said(git.read_sync_tips(location))),
            ("incoming", said(git.list_incoming_commits(location, 9))),
            ("outgoing", said(git.list_outgoing_commits(location, 9))),
            ("unpublished", said(git.list_unpublished_commits(location, 9))),
            ("unpushed", said(git.list_unpushed_commits(location, 9))),
            ("on the upstream", said(git.is_on_upstream(location, id))),
            ("history", said(git.history_page(location, head, 0, 9).map(|page| page.items))),
            ("search", said(git.history_search_page(location, id, "ours", 0, 9).map(|page| page.items))),
            ("files", said(git.commit_files(location, head, None))),
            ("pending", said(git.read_pending_tip(location, id, true, &Cancel::new()))),
            ("count", said(git.count_commits(location, id))),
        ]
    }

    /// A held file is no missing upstream and no unpublished commit: each answer is the right one or `Busy` with the file's
    /// name, and nothing of that moment is remembered.
    #[test]
    fn a_held_file_never_changes_what_is_not_pushed() {
        let test = "sync_commits::held_tests::a_held_file_never_changes_what_is_not_pushed";
        crate::network_stage::in_own_process(test, || {
            let sandbox = common::Sandbox::new("held_history");
            let folder = sandbox.init("r");
            let run = |arguments: &[&str]| drop(common::run(&folder, arguments));
            sandbox.write(&folder, "f", "one\n");
            sandbox.commit(&folder, "both");
            run(&["branch", "-M", "main"]);
            run(&["remote", "add", "origin", "https://example.invalid/r"]);
            run(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
            run(&["config", "branch.main.remote", "origin"]);
            run(&["config", "branch.main.merge", "refs/heads/main"]);
            run(&["tag", "packed"]);
            run(&["pack-refs"]);
            sandbox.write(&folder, "f", "two\n");
            let id = sandbox.commit(&folder, "ours");
            for name in ["refs/remotes/origin/main", "refs/heads/main", "packed-refs"] {
                let git = common::native(Vec::new());
                let location = git.open(&folder).unwrap();
                let good: Vec<String> =
                    answers(&git, &location, &id).into_iter().map(|(_, one)| one.unwrap()).collect();
                assert!(good[2].contains("ours") && good[3].contains("ours") && good[5] == "Some(false)", "{good:?}");
                // (an engine that remembers nothing)
                let git = common::native(Vec::new());
                let file = folder.join(".git").join(name);
                let mode = |mode| std::fs::set_permissions(&file, PermissionsExt::from_mode(mode)).unwrap();
                mode(0o000);
                if std::fs::File::open(&file).is_ok() {
                    return; // (as root)
                }
                crate::held_file::HELD.set(Some(file.clone()));
                let held = answers(&git, &location, &id);
                crate::held_file::HELD.set(None);
                mode(0o600);
                let mut refused = 0;
                for ((what, answer), good) in held.into_iter().zip(&good) {
                    match answer {
                        Ok(answer) => assert_eq!(&answer, good, "{name}, {what}"),
                        Err(error) => {
                            let busy = crate::errors::busy(&error);
                            assert!(busy.is_some_and(|busy| busy.reason.contains(name)), "{name}, {what}: {error:#}");
                            refused += 1;
                        }
                    }
                }
                assert!(refused > 0, "{name}");
                let again: Vec<String> =
                    answers(&git, &location, &id).into_iter().map(|(_, one)| one.unwrap()).collect();
                assert_eq!(again, good, "{name}, afterwards");
            }
            // a file that nobody holds and that cannot be read: the upstream is not there, as for Git
            let git = common::native(Vec::new());
            let location = git.open(&folder).unwrap();
            let file = folder.join(".git/refs/remotes/origin/main");
            std::fs::set_permissions(&file, PermissionsExt::from_mode(0o000)).unwrap();
            assert_eq!(git.read_sync_tips(&location).unwrap().upstream, None);
            std::fs::set_permissions(&file, PermissionsExt::from_mode(0o600)).unwrap();
        });
    }
}
