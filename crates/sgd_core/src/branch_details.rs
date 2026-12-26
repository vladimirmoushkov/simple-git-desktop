//! Upstream details of every local branch and the remote-tracking branch names. Port of
//! `Workspace/Header/BranchInventory.cs` (C# reads them with a short-lived LibGit2Sharp handle; it lives in Core
//! here because Core owns libgit2).
//!
//! Core's `branches` returns only names and worktrees. This reads the upstreams, the ahead/behind counts and the
//! remote-tracking branches with a short-lived, read-only libgit2 handle that is dropped before returning, so no pack
//! file stays open across a write. When libgit2 cannot read the repository the flyout simply shows branches without
//! upstream details (`BranchDetails::default`).

use crate::Git;
use crate::ancestry::Ancestry;
use crate::cancel::{Cancel, Cancelled};
use crate::model::RepositoryLocation;
use crate::native_write::remote_rules::Upstreams;
use crate::object_id::Format;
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
        crate::ref_store::packed_order::check(repository.commondir())?;
        let mut details = BranchDetails::default();
        let Ok(branches) = repository.branches(None) else { return Ok(details) };
        // (one for all: branches share most of their history)
        let mut walk = Ancestry::open(&repository, cancel).ok();
        let config = repository.config().and_then(|mut config| config.snapshot()).ok();
        let ids = Format::of(&repository).ok();
        let mut upstreams =
            config.as_ref().zip(ids).and_then(|(config, ids)| Upstreams::of_all(&repository, config, ids).ok());
        for branch in branches {
            cancel.check()?;
            let Ok((branch, kind)) = branch else { continue };
            if !branch.get().name().is_ok_and(crate::ref_store::is_a_name) {
                continue; // (the branch list has no such name either)
            }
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
            let Some(local) = reference_name.strip_prefix("refs/heads/") else { continue };
            let Some(Ok(Some(upstream_ref))) = upstreams.as_mut().map(|upstreams| upstreams.of(local)) else {
                continue;
            };
            let upstream_ref = upstream_ref.as_str();
            // (an upstream can be a local branch)
            let places = ["refs/remotes/", "refs/heads/", "refs/tags/"];
            let short = places.iter().find_map(|place| upstream_ref.strip_prefix(place));
            let upstream = short.unwrap_or(upstream_ref).to_string();
            let tip = branch.get().peel_to_commit().ok().map(|commit| commit.id());
            let upstream_tip = repository.find_reference(upstream_ref).ok().and_then(|r| r.peel_to_commit().ok());
            let (ahead, behind) = match (tip, upstream_tip) {
                (Some(tip), Some(upstream_tip)) => match walk.as_mut().map(|walk| walk.apart(tip, upstream_tip.id())) {
                    Some(Ok((ahead, behind))) => (Some(ahead as i64), Some(behind as i64)),
                    Some(Err(error)) if error.is::<Cancelled>() => return Err(error),
                    _ => (None, None),
                },
                _ => (None, None),
            };
            details.tracking.insert(name, BranchTracking { upstream, ahead, behind });
        }
        details.remote_branches.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
        Ok(details)
    }
}
