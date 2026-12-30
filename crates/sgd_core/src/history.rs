//! History reads of `Git`: pages of commits and the files of a commit. Split out of `lib.rs` without a change of
//! behaviour.

use crate::Git;
use crate::errors::{git_error, unsupported_error};
use crate::ignored_submodules::{Hidden, Submodules};
use crate::model::*;
use crate::native;
use crate::parse::*;
use anyhow::Result;

impl Git {
    /// One page of History from `tip` (page 0 = newest). C#: `OpenHistory(location, tip, 200).ReadPageAsync(page)`;
    /// what `git log` lists.
    /// `tip` is a commit ID or anything Git resolves to a commit (a branch name, `HEAD`).
    pub fn history_page(
        &self,
        location: &RepositoryLocation,
        tip: &str,
        page: usize,
        page_size: usize,
    ) -> Result<StreamPage<Commit>> {
        crate::held_file::one_answer(location, "the history", || self.history_page_once(location, tip, page, page_size))
    }

    fn history_page_once(
        &self,
        location: &RepositoryLocation,
        tip: &str,
        page: usize,
        page_size: usize,
    ) -> Result<StreamPage<Commit>> {
        let page_size = page_size.max(1);
        let tip = self.resolve_commit(location, tip)?;
        let skip = page * page_size;
        let wanted = page_size + 1; // one more than the page tells whether there is a next page

        let read = match is_object_id(&tip) {
            true => native::try_read_history(self, location, &tip, skip, wanted, None),
            false => Err(None),
        };
        let mut commits = match read {
            Ok(commits) => commits,
            Err(why) => {
                let why = why.unwrap_or_else(|| {
                    "this history cannot be read yet (a replaced or grafted commit, a commit that is missing, a commit \
                     message in another encoding, or a setting that changes what Git shows)"
                        .to_string()
                });
                return Err(unsupported_error("read the history", why));
            }
        };
        let has_next = commits.len() > page_size;
        commits.truncate(page_size);
        Ok(StreamPage { number: page, items: commits, has_next })
    }

    /// A full object ID as is, anything else through `rev-parse --verify --quiet <name>^{commit}`.
    pub(crate) fn resolve_commit(&self, location: &RepositoryLocation, tip: &str) -> Result<String> {
        if is_object_id(tip) {
            return Ok(tip.to_ascii_lowercase());
        }
        match native::try_resolve_commit(self, location, tip) {
            Ok(Some(id)) => Ok(id),
            Ok(None) => Err(git_error(format!("{tip} is not a commit."), 1)),
            Err(why) => {
                let why =
                    why.unwrap_or_else(|| "a replaced or grafted commit, or the repository cannot be opened".into());
                Err(unsupported_error("read the history", format!("{tip} could not be resolved ({why})")))
            }
        }
    }

    /// Files changed by `commit` against `parent` (None = first parent). C#: `ListCommitFilesAsync`.
    pub fn commit_files(
        &self,
        location: &RepositoryLocation,
        commit: &str,
        parent: Option<&str>,
    ) -> Result<Vec<CommitFile>> {
        Ok(self.commit_files_listed(location, commit, parent, Hidden::LeftOut)?.0)
    }

    /// [`Git::commit_files`], and whether the list may be kept: with a submodule among the changes it may not, since a
    /// setting or another `.gitmodules` in the checkout can hide its row or bring it back.
    pub fn commit_files_to_keep(
        &self,
        location: &RepositoryLocation,
        commit: &str,
        parent: Option<&str>,
    ) -> Result<(Vec<CommitFile>, bool)> {
        let (files, submodules) = self.commit_files_listed(location, commit, parent, Hidden::LeftOut)?;
        Ok((files, submodules.changed.is_empty()))
    }

    pub(crate) fn commit_files_listed(
        &self,
        location: &RepositoryLocation,
        commit: &str,
        parent: Option<&str>,
        hidden: Hidden,
    ) -> Result<(Vec<CommitFile>, Submodules)> {
        crate::held_file::one_answer(location, "the files of a commit", || {
            self.commit_files_once(location, commit, parent, hidden)
        })
    }

    fn commit_files_once(
        &self,
        location: &RepositoryLocation,
        commit: &str,
        parent: Option<&str>,
        hidden: Hidden,
    ) -> Result<(Vec<CommitFile>, Submodules)> {
        let commit = self.resolve_commit(location, commit)?;
        let parent = match parent {
            Some(parent) => Some(self.resolve_commit(location, parent)?),
            None => None,
        };
        if is_object_id(&commit) {
            match native::try_list_commit_files(self, location, &commit, parent.as_deref(), hidden) {
                Ok(Some(found)) => {
                    return Ok(found);
                }
                // an object that cannot be read is an error of the read, by its name
                Err(message) => return Err(git_error(message, 128)),
                Ok(None) => {}
            }
        }
        Err(unsupported_error(
            "read the files of a commit",
            native::other_objects_in(self, location).unwrap_or_else(|| {
                "the comparison has renames that could pair either way, more candidates than the rename limit, or a \
                 setting (diff.orderFile) that is not reproduced yet"
                    .to_string()
            }),
        ))
    }
}
