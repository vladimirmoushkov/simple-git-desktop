//! Commits on the checkout's branch that its upstream does not contain: `git rev-list @{upstream}..HEAD`. Port of
//! `GitRepository.Unpushed.cs`.

use crate::Git;
use crate::cancel::Cancel;
use crate::model::*;
use crate::parse::{ensure_object_id, lines};
use anyhow::Result;
use std::sync::Arc;

/// Default for `list_unpushed_commits` (C#: `UnpushedCommitLimit`).
pub const UNPUSHED_COMMIT_LIMIT: usize = 2000;

impl Git {
    /// Whether the upstream of the checked-out branch contains `commit` (a full object ID): `git merge-base --is-ancestor
    /// <commit> @{upstream}`. `None` when there is no upstream to ask; an error when a commit on the way cannot be read, and
    /// then nothing is known.
    pub fn is_on_upstream(&self, location: &RepositoryLocation, commit: &str) -> Result<Option<bool>> {
        self.is_on_upstream_cancellable(location, commit, &Cancel::new())
    }

    /// `is_on_upstream`, which ends with `Cancelled` when `cancel` says so.
    pub fn is_on_upstream_cancellable(
        &self,
        location: &RepositoryLocation,
        commit: &str,
        cancel: &Cancel,
    ) -> Result<Option<bool>> {
        crate::held_file::one_answer(self, location, "the upstream", || {
            self.is_on_upstream_cancellable_once(location, commit, cancel)
        })
    }

    fn is_on_upstream_cancellable_once(
        &self,
        location: &RepositoryLocation,
        commit: &str,
        cancel: &Cancel,
    ) -> Result<Option<bool>> {
        ensure_object_id(commit)?;
        let Some(upstream) = self.read_sync_tips(location)?.upstream else { return Ok(None) };
        if self.read_options().sync_tips != crate::native::ReadRoute::Command
            && let Some(found) = crate::native::try_is_ancestor(self, location, commit, &upstream, cancel)?
        {
            self.used("is_on_upstream", true);
            return Ok(Some(found));
        }
        self.used("is_on_upstream", false);
        self.no_command_route("see whether the upstream has a commit", || {
            "the commits could not be read here (one is missing, damaged, replaced or grafted, or the repository could not be \
             read)"
                .to_string()
        })?;
        let arguments = ["merge-base", "--is-ancestor", commit, &upstream];
        let result = self.run(location.command_directory(), &arguments)?;
        result.ensure_success(&[1])?;
        Ok(Some(result.exit_code == 0))
    }

    /// IDs reachable from HEAD and not from its upstream (`git rev-list --max-count=limit @{upstream}..HEAD`),
    /// including commits that arrived through merges. One Git process; the answer is reused (the same `Arc`) while
    /// HEAD, references and configuration are unchanged (`read_repository_stamp`). Empty when HEAD is unborn or
    /// detached, or the branch has no upstream (or its upstream ref is missing). C#: `ListUnpushedCommitsAsync`.
    pub fn list_unpushed_commits(&self, location: &RepositoryLocation, limit: usize) -> Result<Arc<UnpushedCommits>> {
        self.list_unpushed_commits_cancellable(location, limit, &Cancel::new())
    }

    /// `list_unpushed_commits`, which ends with `Cancelled` when `cancel` says so.
    pub fn list_unpushed_commits_cancellable(
        &self,
        location: &RepositoryLocation,
        limit: usize,
        cancel: &Cancel,
    ) -> Result<Arc<UnpushedCommits>> {
        crate::held_file::one_answer(self, location, "the commits that are not pushed", || {
            self.list_unpushed_commits_cancellable_once(location, limit, cancel)
        })
    }

    fn list_unpushed_commits_cancellable_once(
        &self,
        location: &RepositoryLocation,
        limit: usize,
        cancel: &Cancel,
    ) -> Result<Arc<UnpushedCommits>> {
        if limit == 0 {
            anyhow::bail!("The limit must be greater than zero.");
        }
        let Some(worktree) = &location.worktree_path else { return Ok(Arc::new(UnpushedCommits::default())) };
        let stamp = self.read_repository_stamp(location);
        let key = location.git_directory.to_string_lossy().into_owned();
        if self.read_options().cache_unpushed
            && let Some((cached_stamp, cached_limit, result)) = self.inner.state.unpushed.lock().unwrap().get(&key)
            && *cached_limit == limit
            && !stamp
                .compare_to(Some(cached_stamp))
                .intersects(RepositoryChanges::HEAD | RepositoryChanges::REFERENCES | RepositoryChanges::CONFIGURATION)
        {
            return Ok(result.clone());
        }

        if self.read_options().sync_tips != crate::native::ReadRoute::Command
            && let Some(commits) = self.try_list_unpushed_native(location, limit, cancel)?
        {
            self.used("unpushed", true);
            let commits = Arc::new(commits);
            self.inner.state.unpushed.lock().unwrap().insert(key, (stamp, limit, commits.clone()));
            return Ok(commits);
        }
        self.used("unpushed", false);
        self.no_command_route("list the commits that are not pushed", || {
            "the commits could not be listed here (a replaced or grafted commit, or the repository could not be read)"
                .to_string()
        })?;
        let count = format!("--max-count={}", limit + 1);
        let result = self.run(worktree, &["rev-list", &count, "@{upstream}..HEAD", "--"])?;
        let commits = if result.exit_code == 128 && Git::is_missing_upstream(&result.error) {
            UnpushedCommits::default()
        } else {
            result.ensure_success(&[])?;
            let mut ids: Vec<String> = lines(&result.output).into_iter().map(str::to_string).collect();
            if ids.len() > limit {
                ids.truncate(limit);
                UnpushedCommits { ids, truncated: true }
            } else {
                UnpushedCommits { ids, truncated: false }
            }
        };
        let commits = Arc::new(commits);
        self.inner.state.unpushed.lock().unwrap().insert(key, (stamp, limit, commits.clone()));
        Ok(commits)
    }

    /// `list_unpushed_commits` in-process: HEAD's upstream from the configuration (as `rev-parse @{upstream}`), then
    /// the commits of HEAD the upstream does not contain, newest first. None where this read cannot answer.
    fn try_list_unpushed_native(
        &self,
        location: &RepositoryLocation,
        limit: usize,
        cancel: &Cancel,
    ) -> Result<Option<UnpushedCommits>> {
        let Some(tips) = self.try_read_sync_tips(location) else { return Ok(None) };
        let (Some(head), Some(upstream)) = (tips.head, tips.upstream) else {
            return Ok(Some(UnpushedCommits::default()));
        };
        let ids = crate::native::try_range_ids(self, location, &head, &upstream, limit, cancel)?;
        Ok(ids.map(|mut ids| {
            let truncated = ids.len() > limit;
            ids.truncate(limit);
            UnpushedCommits { ids, truncated }
        }))
    }

    /// Git's answers (`LC_ALL=C`) when there is nothing to compare against: older Git (2.39) gives them with exit
    /// 128 even to `rev-parse --verify --quiet @{upstream}`, which newer Git answers with a quiet exit 1.
    /// C#: `IsMissingUpstream`.
    pub fn is_missing_upstream(error: &str) -> bool {
        let message = error.trim();
        message.starts_with("fatal: no upstream configured for branch ")
            || message.starts_with("fatal: HEAD does not point to a branch")
            || message.starts_with("fatal: no such branch: ")
            || (message.starts_with("fatal: upstream branch ")
                && message.contains("not stored as a remote-tracking branch"))
            || message == "fatal: bad revision '@{upstream}..HEAD'"
    }
}
