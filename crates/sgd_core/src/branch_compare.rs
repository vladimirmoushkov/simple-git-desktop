//! How two commits stand to each other, for the page "Compare branches". New in the Rust edition; no C# file.
//!
//! Everything here only reads, and nothing turns to a Git program: what cannot be answered as Git would is refused by
//! name. The twins are tests/branch_compare.rs.

use crate::ancestry::Ancestry;
use crate::cancel::invalid_argument;
use crate::config_value;
use crate::model::*;
use crate::native::{self, TreeDelta};
use crate::native_write::orders_of_merge_bases;
use crate::object_id::Format;
use crate::parse::is_object_id;
use crate::process::{git_error, unsupported_error};
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Oid, Repository};

/// How two commits stand to each other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchComparison {
    /// Full ids, lower case.
    pub one: String,
    pub two: String,
    /// In `one`, not in `two`.
    pub ahead: usize,
    /// In `two`, not in `one`.
    pub behind: usize,
    pub base: CommonCommit,
    /// The repository has a non-empty `shallow` file.
    pub is_shallow: bool,
}

/// The merge base `git diff one...two` takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommonCommit {
    None,
    One(String),
    /// Several: the one Git takes.
    Newest(String),
    /// Several, and Git's choice is not known.
    Uncertain,
}

impl Git {
    /// `git rev-list --left-right --count one...two` and the merge base `git diff one...two` takes (and `two...one`;
    /// where the two differ the base is [`CommonCommit::Uncertain`]).
    pub fn compare_commits(
        &self,
        location: &RepositoryLocation,
        one: &str,
        two: &str,
        cancel: &Cancel,
    ) -> Result<BranchComparison> {
        let (one, two) = (full_id(one)?, full_id(two)?);
        cancel.check()?;
        let found = crate::held_file::one_answer(self, location, "the history", || {
            self.compare_commits_once(location, &one, &two, cancel)
        });
        cancel.check()?;
        found
    }

    fn compare_commits_once(
        &self,
        location: &RepositoryLocation,
        one: &str,
        two: &str,
        cancel: &Cancel,
    ) -> Result<BranchComparison> {
        let Some(lease) = native::history_reader(self, location) else {
            return Err(self.declined(location, "compare the branches", "the history cannot be read here"));
        };
        let repo = lease.repository();
        let is_shallow = std::fs::metadata(location.common_directory.join("shallow")).is_ok_and(|file| file.len() > 0);
        let mut found = BranchComparison {
            one: one.to_string(),
            two: two.to_string(),
            ahead: 0,
            behind: 0,
            base: CommonCommit::One(one.to_string()),
            is_shallow,
        };
        let (first, second) = (id_of(repo, one)?, id_of(repo, two)?);
        if first == second {
            return Ok(found);
        }
        let mut walk = Ancestry::open(repo, cancel)?;
        (found.ahead, found.behind) = walk.apart(first, second)?;
        let meets = walk.meeting();
        let heavy = walk.is_heavy();
        drop(walk);
        found.base = common_commit(repo, &meets, first, second)?;
        if heavy {
            lease.discard();
        }
        Ok(found)
    }

    /// Page `page` (from 0) of `git log without..tip`. `total` is the count from [`Git::compare_commits`].
    #[allow(clippy::too_many_arguments)]
    pub fn list_commits_without(
        &self,
        location: &RepositoryLocation,
        tip: &str,
        without: &str,
        page: usize,
        page_size: usize,
        total: usize,
        cancel: &Cancel,
    ) -> Result<StreamPage<Commit>> {
        let (tip, without) = (full_id(tip)?, full_id(without)?);
        let page_size = page_size.max(1);
        cancel.check()?;
        let found = crate::held_file::one_answer(self, location, "the history", || {
            let skip = page.saturating_mul(page_size);
            let commits = native::try_read_range_page(self, location, &tip, &without, skip, page_size, cancel)?;
            commits.ok_or_else(|| {
                self.declined(
                    location,
                    "read the commits of a range",
                    "the commits could not be listed here (a commit message in another encoding, or a setting that \
                     changes what Git shows)",
                )
            })
        });
        cancel.check()?;
        let has_next = page.saturating_add(1).saturating_mul(page_size) < total;
        Ok(StreamPage { number: page, items: found?, has_next })
    }

    /// `git diff --name-status -M from to` of two commits, the renames paired as the repository's `diff.renameLimit`
    /// allows. A submodule that a setting says to ignore altogether has no row (`ignored_submodules`).
    pub fn list_changed_files(
        &self,
        location: &RepositoryLocation,
        from: &str,
        to: &str,
        cancel: &Cancel,
    ) -> Result<Vec<CommitFile>> {
        Ok(self.changed_files_to_keep(location, from, to, cancel)?.0)
    }

    /// [`Git::list_changed_files`], and whether the list may be kept: with a submodule among the changes it may not, since
    /// a setting or another `.gitmodules` in the checkout can hide its row or bring it back.
    pub fn changed_files_to_keep(
        &self,
        location: &RepositoryLocation,
        from: &str,
        to: &str,
        cancel: &Cancel,
    ) -> Result<(Vec<CommitFile>, bool)> {
        let (from, to) = (full_id(from)?, full_id(to)?);
        cancel.check()?;
        let found = crate::held_file::one_answer(self, location, "the history", || {
            self.list_changed_files_once(location, &from, &to, cancel)
        });
        cancel.check()?;
        found
    }

    fn list_changed_files_once(
        &self,
        location: &RepositoryLocation,
        from: &str,
        to: &str,
        cancel: &Cancel,
    ) -> Result<(Vec<CommitFile>, bool)> {
        const UNREAD: &str = "the comparison has renames that could pair either way, more candidates than can be \
                              compared, or a setting (diff.orderFile) that is not reproduced yet";
        let Some((lease, config)) = native::changes_reader(self, location) else {
            return Err(self.declined(location, "compare the files", UNREAD));
        };
        let repo = lease.repository();
        let tree_of = |id: &str| -> Result<Oid> {
            let commit = repo.find_commit(id_of(repo, id)?);
            let commit = commit.map_err(|error| {
                git_error(format!("fatal: the commit {id} could not be read: {}", error.message()), 128)
            })?;
            Ok(commit.tree_id())
        };
        let (before, after) = (tree_of(from)?, tree_of(to)?);
        let limit = rename_limit(&config, "compare the files")?;
        let has_submodule = std::cell::Cell::new(false);
        let leave_out = |deltas: &mut Vec<TreeDelta>| {
            crate::ignored_submodules::leave_out(self, location, &config, deltas)
                .map(|found| has_submodule.set(!found.changed.is_empty()))
        };
        let stop = || cancel.is_cancelled();
        let found = native::files_between(self, location, repo, &config, Some(before), after, limit, &leave_out, &stop);
        match found {
            Ok(Some(files)) => Ok((files, !has_submodule.get())),
            Ok(None) => Err(self.declined(location, "compare the files", UNREAD)),
            Err(message) => Err(git_error(message, 128)),
        }
    }

    /// The refusal of a read here: there is no command route.
    fn declined(&self, location: &RepositoryLocation, operation: &str, reason: &str) -> anyhow::Error {
        unsupported_error(operation, native::other_objects_in(self, location).unwrap_or_else(|| reason.to_string()))
    }
}

/// `diff.renameLimit`: 1,000 when it is not set, 0 (no limit) for 0 and below. `diff.renames` is not asked: `-M` wins.
pub(crate) fn rename_limit(config: &git2::Config, operation: &str) -> Result<usize> {
    let unreadable = || unsupported_error(operation, "diff.renameLimit is not a number".to_string());
    match config_value::setting(config, "diff.renameLimit").map_err(|_| unreadable())? {
        None => Ok(1_000),
        Some(setting) => Ok(usize::try_from(setting.number().map_err(|_| unreadable())?).unwrap_or(0)),
    }
}

fn full_id(value: &str) -> Result<String> {
    if !is_object_id(value) {
        return Err(invalid_argument("A full Git object ID is required."));
    }
    Ok(value.to_ascii_lowercase())
}

/// The id in the format the repository has.
fn id_of(repo: &Repository, id: &str) -> Result<Oid> {
    let format = Format::of(repo)?;
    format.parse(id).map_err(|_| invalid_argument("A full Git object ID of the repository's format is required."))
}

/// Which merge base Git takes, from the commits where the walk met.
fn common_commit(repo: &Repository, meets: &[Oid], one: Oid, two: Oid) -> Result<CommonCommit> {
    match meets {
        [] => return Ok(CommonCommit::None),
        [only] => return Ok(CommonCommit::One(only.to_string())),
        _ => {}
    }
    // `git diff a...b` takes the first line of `git merge-base --all a b`, the newest: the last of each order. With
    // bases of one date the order of the arguments decides, so both are asked.
    let newest = |tips: [Oid; 2]| -> Result<Option<(Oid, usize)>> {
        let Some(orders) = orders_of_merge_bases(repo, tips)? else { return Ok(None) };
        let mut last = orders.iter().map(|order| order.last().map(|id| (*id, order.len())));
        let first = last.next().flatten();
        Ok(first.filter(|first| last.all(|other| other == Some(*first))))
    };
    Ok(match (newest([two, one])?, newest([one, two])?) {
        (Some((id, count)), Some((other, _))) if id == other => {
            if count == 1 {
                CommonCommit::One(id.to_string())
            } else {
                CommonCommit::Newest(id.to_string())
            }
        }
        _ => CommonCommit::Uncertain,
    })
}
