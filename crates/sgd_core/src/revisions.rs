//! Rewriting local history: undo the last commit, squash consecutive commits, merge a branch fast-forward, and the
//! checks of a remote rewrite. Port of `GitRepository.Revisions.cs`.
//!
//! The push of a remote rewrite (`RewriteRemoteAsync`) goes through the transport module: `verify_remote_rewrite`
//! is the part of it that checks the checkout and the lease.

use crate::Git;
use crate::cancel::Cancel;
use crate::errors::git_error;
use crate::model::*;
use crate::parse::ensure_object_id;
use crate::progress::Progress;
use crate::repository::require_worktree;
use crate::write_guard::WriteKind;
use anyhow::Result;
use std::path::Path;

/// C#: `GitRepository.MaximumRewriteDivergence`.
pub const MAXIMUM_REWRITE_DIVERGENCE: usize = 5;

/// C#: `GitRepository.IsSmallRemoteRewrite`.
pub fn is_small_remote_rewrite(ahead: i64, behind: i64) -> bool {
    (0..=MAXIMUM_REWRITE_DIVERGENCE as i64).contains(&ahead)
        && (0..=MAXIMUM_REWRITE_DIVERGENCE as i64).contains(&behind)
}

/// C#: `Upstream`: a branch's tracking reference, remote and the branch it follows there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Upstream {
    pub tracking_ref: String,
    pub remote: String,
    pub remote_ref: String,
}

impl Git {
    /// Undoes the last commit and returns its message. C#: `UndoCommitAsync`.
    pub fn undo_commit(&self, location: &RepositoryLocation, branch: &str, expected_head: &str) -> Result<String> {
        Ok(self.undo_commit_with_placement(location, branch, expected_head)?.message)
    }

    /// Undoes the last commit: moves the branch to its parent (or removes an unborn branch's only commit) and keeps
    /// the commit's changes in the files, not staged; an index that holds changes already stays as it is. C#: `UndoCommitWithPlacementAsync`.
    pub fn undo_commit_with_placement(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        expected_head: &str,
    ) -> Result<UndoCommitResult> {
        self.undo_commit_agreed(location, branch, expected_head, None)
    }

    /// [`Git::undo_commit_with_placement`] in a sparse checkout, where an undo can leave files of the commit out of the next
    /// one. It then ends with [`UndoLeavesOut`](crate::UndoLeavesOut) and nothing changed; `agreed` is the one the person
    /// was shown and said yes to. When other files are left out by then, it asks again.
    pub fn undo_commit_agreed(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        expected_head: &str,
        agreed: Option<&crate::UndoLeavesOut>,
    ) -> Result<UndoCommitResult> {
        self.in_write_lock(location, WriteKind::UndoCommit, &Cancel::new(), None, || {
            crate::native_write::undo_commit_agreed(self, location, branch, expected_head, agreed, &Cancel::new())
        })
    }

    /// The full messages of `commits`, in the order given. C#: `ReadMessagesAsync`.
    pub fn read_messages(
        &self,
        location: &RepositoryLocation,
        commits: &[String],
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        if commits.is_empty() {
            return Ok(vec![]);
        }
        cancel.check()?;
        for id in commits {
            ensure_object_id(id)?;
        }
        let found = crate::native_picks::read_messages(self, location, commits)
            .map_err(|decline| crate::errors::unsupported_error("read the commit messages", decline.to_string()))?;
        cancel.check()?;
        found
            .into_iter()
            .map(|message| {
                message.ok_or_else(|| git_error("Git could not read one of the selected commit messages.", 1))
            })
            .collect()
    }

    /// Replaces consecutive commits of the checked-out branch with one commit that has their combined tree, and
    /// replays the commits after them. C#: `SquashCommitsAsync`.
    pub fn squash_commits(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        expected_head: &str,
        commits: &[String],
        message: &str,
        identity: Option<&Identity>,
    ) -> Result<()> {
        self.squash_commits_with(location, branch, expected_head, commits, message, identity, None, &Cancel::new())
    }

    /// As `squash_commits`. While `progress` says that the person's signing program is waited for, `cancel` ends it and
    /// nothing is changed.
    #[allow(clippy::too_many_arguments)]
    pub fn squash_commits_with(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        expected_head: &str,
        commits: &[String],
        message: &str,
        identity: Option<&Identity>,
        progress: Option<&dyn Fn(crate::Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        if commits.len() < 2 {
            anyhow::bail!("Select at least two commits.");
        }
        if message.trim().is_empty() {
            anyhow::bail!("A commit message is required.");
        }
        for id in commits {
            ensure_object_id(id)?;
        }
        self.in_write_lock(location, WriteKind::Squash, &Cancel::new(), None, || {
            crate::native_write::rewrite::squash_with_progress(
                self,
                location,
                branch,
                expected_head,
                commits,
                message,
                identity,
                progress,
                cancel,
            )
        })
        .map(|_| ())
    }

    /// `git merge --ff --no-edit -- <source>` (by its long name where `name_of_branch` says so) into the checked-out
    /// `branch`; `source` is a local branch or an upstream ([`MergeSource`]). C#: `MergeBranchAsync`, both
    /// variants. `cancel` ends it until the first file is about to change, and after that where the reports say so
    /// (`Progress::can_cancel`). It also ends a hook and the wait for the signing program: the merge is in progress then,
    /// with its changes staged. `progress` hears "Updating files" with how many are done.
    pub fn merge_branch<'a>(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        expected_head: &str,
        source: impl Into<MergeSource<'a>>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        self.merge_branch_noticing(location, branch, expected_head, source, progress, cancel).map(|_| ())
    }

    /// As `merge_branch`; also returns the notices of files that could not be handled and were left as they are (Git prints
    /// them as warnings and goes on).
    pub fn merge_branch_noticing<'a>(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        expected_head: &str,
        source: impl Into<MergeSource<'a>>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        let (source, words) = (source.into(), crate::native_write::declined::MERGE);
        self.in_write_lock_with_large_files(location, WriteKind::Merge, cancel, progress, |round| {
            crate::native_write::merge_branch_in_round(
                self,
                location,
                branch,
                expected_head,
                source,
                progress,
                cancel,
                round,
            )
        })
        // (also what the download refuses)
        .map_err(|error| crate::native_write::declined::in_words(error, words))
    }

    /// What `merge_branch` is given to merge the upstream of `branch`: the full name of the reference and the commit it
    /// names now. `None` without an upstream, or when what it names is not there.
    pub fn upstream_tip(&self, location: &RepositoryLocation, branch: &str) -> Result<Option<(String, String)>> {
        let directory = require_worktree(location)?;
        let Some(upstream) = self.find_upstream(&directory, branch)? else { return Ok(None) };
        let repo = git2::Repository::open(&directory)
            .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
        let id = match repo.refname_to_id(&upstream.tracking_ref) {
            Ok(id) => Some(id),
            Err(error) if error.code() == git2::ErrorCode::NotFound => None,
            Err(error) => return Err(git_error(format!("fatal: {}", error.message()), 128)),
        };
        Ok(id.map(|id| (upstream.tracking_ref, id.to_string())))
    }

    /// Checks that a rewrite of `branch` to `local_commit` is possible (the branch tracks a remote branch, which was
    /// fetched, and the two differ by a few commits) and records the remote tip it will replace.
    /// C#: `PrepareRemoteRewriteAsync`.
    pub fn prepare_remote_rewrite(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        local_commit: &str,
        cancel: &Cancel,
    ) -> Result<RemoteRewrite> {
        ensure_object_id(local_commit)?;
        let directory = require_worktree(location)?;
        cancel.check()?;
        let upstream = self.find_upstream(&directory, branch)?;
        cancel.check()?;
        let Some(upstream) = upstream.filter(|u| u.remote != "." && !u.tracking_ref.is_empty()) else {
            return Err(git_error("Choose a branch tracking a remote branch.", 1));
        };

        let expected_commit = crate::native_picks::rev_parse_commit(self, &directory, &upstream.tracking_ref)
            .map_err(|decline| crate::errors::unsupported_error("read the remote branch", decline.to_string()))?
            .ok_or_else(|| git_error("Fetch the remote branch before preparing a rewrite.", 1))?;
        cancel.check()?;
        self.require_small_rewrite(&directory, local_commit, &expected_commit)?;
        cancel.check()?;
        let push_url = self.read_push_url(&directory, &upstream.remote)?;
        Ok(RemoteRewrite {
            branch: branch.to_string(),
            local_commit: local_commit.to_string(),
            remote: upstream.remote,
            remote_ref: upstream.remote_ref,
            expected_remote_commit: expected_commit,
            push_url,
        })
    }

    /// C#: `RequireSmallRewriteAsync`.
    pub(crate) fn require_small_rewrite(&self, directory: &Path, local: &str, remote: &str) -> Result<()> {
        let (ahead, behind) =
            crate::native_picks::divergence(self, directory, local, remote, MAXIMUM_REWRITE_DIVERGENCE).map_err(
                |decline| {
                    crate::errors::unsupported_error("check how far a remote rewrite reaches", decline.to_string())
                },
            )?;
        if !is_small_remote_rewrite(ahead as i64, behind as i64) {
            return Err(git_error(
                format!(
                    "Remote rewrite is available for differences of up to {MAXIMUM_REWRITE_DIVERGENCE} commits on either side."
                ),
                1,
            ));
        }
        Ok(())
    }

    /// C#: `ReadPushUrlAsync`.
    pub(crate) fn read_push_url(&self, directory: &Path, remote: &str) -> Result<String> {
        let urls = crate::native_picks::push_urls(self, directory, remote)
            .map_err(|decline| crate::errors::unsupported_error("read the push URL", decline.to_string()))?;
        if urls.len() != 1 {
            return Err(git_error("Remote rewrite requires a single push URL.", 1));
        }
        Ok(urls.into_iter().next().unwrap_or_default())
    }

    /// The upstream of `branch`: its tracking reference, remote and the branch it follows there; None without one.
    /// C#: `FindUpstreamAsync`.
    pub(crate) fn find_upstream(&self, directory: &Path, branch: &str) -> Result<Option<Upstream>> {
        crate::native_picks::upstream(self, directory, branch)
            .map_err(|decline| crate::errors::unsupported_error("read the upstream", decline.to_string()))
    }
}

/// A name that is unique to this call (C#: `Guid.NewGuid().ToString("N")`).
pub(crate) fn unique_name() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{:x}{:x}{:x}", std::process::id(), nanos, COUNTER.fetch_add(1, Ordering::Relaxed))
}
