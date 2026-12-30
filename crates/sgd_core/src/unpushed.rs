//! Commits on the checkout's branch that its upstream does not contain: `git rev-list @{upstream}..HEAD`. Port of
//! `GitRepository.Unpushed.cs`.

use crate::Git;
use crate::cancel::Cancel;
use crate::errors::unsupported_error;
use crate::model::*;
use crate::parse::ensure_object_id;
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
        crate::held_file::one_answer(location, "the upstream", || {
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
        if let Some(found) = crate::native::try_is_ancestor(self, location, commit, &upstream, cancel)? {
            return Ok(Some(found));
        }
        Err(unsupported_error(
            "see whether the upstream has a commit",
            "the commits could not be read here (one is missing, damaged, replaced or grafted, or the repository could not be \
             read)",
        ))
    }

    /// IDs reachable from HEAD and not from its upstream (`git rev-list --max-count=limit @{upstream}..HEAD`),
    /// including commits that arrived through merges. The answer is reused (the same `Arc`) while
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
        crate::held_file::one_answer(location, "the commits that are not pushed", || {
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
        if location.worktree_path.is_none() {
            return Ok(Arc::new(UnpushedCommits::default()));
        }
        let stamp = self.read_repository_stamp(location);
        let key = location.git_directory.to_string_lossy().into_owned();
        if let Some((cached_stamp, cached_limit, result)) = self.inner.state.unpushed.lock().unwrap().get(&key)
            && *cached_limit == limit
            && !stamp
                .compare_to(Some(cached_stamp))
                .intersects(RepositoryChanges::HEAD | RepositoryChanges::REFERENCES | RepositoryChanges::CONFIGURATION)
        {
            return Ok(result.clone());
        }

        if let Some(commits) = self.try_list_unpushed_native(location, limit, cancel)? {
            let commits = Arc::new(commits);
            self.inner.state.unpushed.lock().unwrap().insert(key, (stamp, limit, commits.clone()));
            return Ok(commits);
        }
        Err(unsupported_error(
            "list the commits that are not pushed",
            "the commits could not be listed here (a replaced or grafted commit, or the repository could not be read)",
        ))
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
}
