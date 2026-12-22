//! Upstream details of every local branch and the remote-tracking branch names. Port of
//! `Workspace/Header/BranchInventory.cs` (C# reads them with a short-lived LibGit2Sharp handle; it lives in Core
//! here because Core owns libgit2).
//!
//! Core's `branches` returns only names and worktrees. This reads the upstreams, the ahead/behind counts and the
//! remote-tracking branches with a short-lived, read-only libgit2 handle that is dropped before returning, so no pack
//! file stays open across a write. When libgit2 cannot read the repository the flyout simply shows branches without
//! upstream details (`BranchDetails::default`).

use crate::Git;
use crate::cancel::Cancel;
use crate::model::RepositoryLocation;
use anyhow::Result;
use git2::{BranchType, Repository};
use std::collections::HashMap;

/// A local branch's upstream and its ahead/behind counts at the last fetch. C#: `BranchTracking`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchTracking {
    /// The upstream's short name ("origin/main").
    pub upstream: String,
    pub ahead: Option<i64>,
    pub behind: Option<i64>,
}

impl BranchTracking {
    /// The upstream ref no longer exists (deleted on the remote and pruned).
    pub fn is_gone(&self) -> bool {
        self.ahead.is_none()
    }
}

/// Upstream details of every local branch, and the remote-tracking branch names. C#: `BranchDetails`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BranchDetails {
    pub tracking: HashMap<String, BranchTracking>,
    pub remote_branches: Vec<String>,
}

impl Git {
    /// Reads the details; a repository libgit2 cannot read gives the empty details. Cancelling stops between
    /// branches (`Cancelled`). C#: `BranchInventory.Read`.
    pub fn read_branch_details(&self, location: &RepositoryLocation, cancel: &Cancel) -> Result<BranchDetails> {
        cancel.check()?;
        if let Err(reason) = self.activate_search_paths() {
            return Err(crate::process::unsupported_error("read the branches", reason.reason().to_string()));
        }
        let Ok(repository) = Repository::open(&location.git_directory) else { return Ok(BranchDetails::default()) };
        let mut details = BranchDetails::default();
        let Ok(branches) = repository.branches(None) else { return Ok(details) };
        for branch in branches {
            cancel.check()?;
            let Ok((branch, kind)) = branch else { continue };
            let Ok(name) = branch.name() else { continue };
            let name = name.to_string();
            if kind == BranchType::Remote {
                if !name.ends_with("/HEAD") {
                    details.remote_branches.push(name);
                }
                continue;
            }
            let Ok(reference_name) = branch.get().name() else { continue };
            // The configured upstream, even when its remote-tracking ref is gone (then there are no counts).
            let Ok(upstream_ref) = repository.branch_upstream_name(reference_name) else { continue };
            let Ok(upstream_ref) = upstream_ref.as_str() else { continue };
            // (an upstream can be a local branch)
            let short = upstream_ref.strip_prefix("refs/remotes/").or_else(|| upstream_ref.strip_prefix("refs/heads/"));
            let upstream = short.unwrap_or(upstream_ref).to_string();
            let tip = branch.get().peel_to_commit().ok().map(|commit| commit.id());
            let upstream_tip = repository.find_reference(upstream_ref).ok().and_then(|r| r.peel_to_commit().ok());
            let (ahead, behind) = match (tip, upstream_tip) {
                (Some(tip), Some(upstream_tip)) => match repository.graph_ahead_behind(tip, upstream_tip.id()) {
                    Ok((ahead, behind)) => (Some(ahead as i64), Some(behind as i64)),
                    Err(_) => (None, None),
                },
                _ => (None, None),
            };
            details.tracking.insert(name, BranchTracking { upstream, ahead, behind });
        }
        details.remote_branches.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
        Ok(details)
    }
}
