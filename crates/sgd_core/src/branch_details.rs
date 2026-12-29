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
use crate::network_packed::file_key;
use crate::object_id::Format;
use crate::ref_store::{BRANCHES, Found, branches_to_show};
use anyhow::Result;
use git2::{Oid, Repository};
use std::collections::{HashMap, HashSet};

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
    /// Reads the details; a repository libgit2 cannot read gives the empty details, and one of
    /// whose files another program holds is an error. Cancelling stops between
    /// branches (`Cancelled`). C#: `BranchInventory.Read`.
    pub fn read_branch_details(&self, location: &RepositoryLocation, cancel: &Cancel) -> Result<BranchDetails> {
        let read = crate::held_file::one_read(|| Some(location.clone()), || self.branch_details(location, cancel));
        read.map_err(|error| crate::held_file::told_branches(location, error))
    }

    fn branch_details(&self, location: &RepositoryLocation, cancel: &Cancel) -> Result<BranchDetails> {
        cancel.check()?;
        if let Err(reason) = self.activate_search_paths() {
            return Err(crate::process::unsupported_error("read the branches", reason.reason().to_string()));
        }
        let Ok(repository) = Repository::open(&location.git_directory) else {
            return crate::held_file::no_branches(location).map_or_else(|| Ok(BranchDetails::default()), Err);
        };
        crate::ref_store::packed_order::check(repository.commondir())?;
        let listed = match branches_to_show(&repository, &BRANCHES) {
            Ok(listed) => listed,
            Err(_) => match crate::held_file::no_branches(location) {
                Some(error) => return Err(error),
                None => of_the_library(&repository)?,
            },
        };
        details_of(&repository, &listed, cancel)
    }
}

/// The branches one after the other, without those that cannot be read. An error when they cannot all be listed.
fn of_the_library(repository: &Repository) -> Result<Vec<Found>> {
    let branches = repository.branches(None).map_err(|error| crate::native_write::fatal(&error))?;
    let found = branches.flatten().filter_map(|(branch, _)| {
        let name = branch.get().name().ok().filter(|name| crate::ref_store::is_a_name(name))?;
        Some((name.to_string(), branch.get().target()))
    });
    Ok(found.collect())
}

/// The details of the branches `listed`, and of no other moment's: an upstream that is a branch has the tip it has there.
/// `repository`: that of the checkout, whose configuration names the upstreams.
pub(crate) fn details_of(repository: &Repository, listed: &[Found], cancel: &Cancel) -> Result<BranchDetails> {
    let mut details = BranchDetails::default();
    let config = crate::config_value::as_they_are(repository).ok();
    // (one for all: branches share most of their history)
    let mut walk = config.as_ref().and_then(|config| Ancestry::open_with(repository, config, cancel).ok());
    let ids = Format::of(repository).ok();
    let mut upstreams =
        config.as_ref().zip(ids).and_then(|(config, ids)| Upstreams::of_all(repository, config, ids).ok());
    let tips: HashMap<&str, Option<Oid>> = listed.iter().map(|(name, target)| (name.as_str(), *target)).collect();
    let folds = crate::network_packed::merges_names(repository);
    let keys: HashSet<String> = match folds {
        true => listed.iter().map(|(name, _)| file_key(name, true)).collect(),
        false => HashSet::new(),
    };
    let read = |name: &str| Some(repository.find_reference(name).ok()?.peel_to_commit().ok()?.id());
    let commit_of = |name: &str| match tips.get(name) {
        Some(Some(id)) => Some(repository.find_object(*id, None).ok()?.peel_to_commit().ok()?.id()),
        Some(None) => read(name), // (symbolic)
        // a branch that is not in the list is not there, but under another spelling that the disk has one file for
        None if BRANCHES.iter().any(|folder| name.starts_with(folder)) && !keys.contains(&file_key(name, folds)) => {
            None
        }
        None => read(name),
    };
    for (full, _) in listed {
        cancel.check()?;
        if let Some(name) = full.strip_prefix("refs/remotes/") {
            if !name.ends_with("/HEAD") {
                details.remote_branches.push(name.to_string());
            }
            continue;
        }
        // The configured upstream, even when its remote-tracking ref is gone (then there are no counts).
        let Some(local) = full.strip_prefix("refs/heads/") else { continue };
        let Some(Ok(Some(upstream_ref))) = upstreams.as_mut().map(|upstreams| upstreams.of(local)) else {
            continue;
        };
        let upstream_ref = upstream_ref.as_str();
        // (an upstream can be a local branch)
        let places = ["refs/remotes/", "refs/heads/", "refs/tags/"];
        let short = places.iter().find_map(|place| upstream_ref.strip_prefix(place));
        let upstream = short.unwrap_or(upstream_ref).to_string();
        let (ahead, behind) = match (commit_of(full), commit_of(upstream_ref)) {
            (Some(tip), Some(upstream_tip)) => match walk.as_mut().map(|walk| walk.apart(tip, upstream_tip)) {
                Some(Ok((ahead, behind))) => (Some(ahead as i64), Some(behind as i64)),
                Some(Err(error)) if error.is::<Cancelled>() => return Err(error),
                _ => (None, None),
            },
            _ => (None, None),
        };
        details.tracking.insert(local.to_string(), BranchTracking { upstream, ahead, behind });
    }
    details.remote_branches.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
    Ok(details)
}
