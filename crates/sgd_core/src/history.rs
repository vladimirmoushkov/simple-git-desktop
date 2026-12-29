//! History reads of `Git`: pages of commits and the files of a commit. Split out of `lib.rs` without a change of
//! behaviour.

use crate::Git;
use crate::ignored_submodules::{Hidden, Submodules};
use crate::model::*;
use crate::native::{self, ReadRoute};
use crate::parse::*;
use crate::process::*;
use anyhow::Result;

impl Git {
    /// One page of History from `tip` (page 0 = newest). C#: `OpenHistory(location, tip, 200).ReadPageAsync(page)`;
    /// the first 256 commits come from libgit2 like the C# native route, later pages from `git log`.
    /// `tip` is a commit ID or anything Git resolves to a commit (a branch name, `HEAD`).
    pub fn history_page(
        &self,
        location: &RepositoryLocation,
        tip: &str,
        page: usize,
        page_size: usize,
    ) -> Result<StreamPage<Commit>> {
        crate::held_file::one_answer(self, location, "the history", || {
            self.history_page_once(location, tip, page, page_size)
        })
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
        let options = self.read_options();

        let (mut commits, mut why): (Option<Vec<Commit>>, _) = (None, None);
        if options.history != ReadRoute::Command && is_object_id(&tip) {
            match native::try_read_history(self, location, &tip, skip, wanted, None) {
                Ok(page) => commits = Some(page),
                Err(reason) => why = reason,
            }
        }
        self.used("history", commits.is_some());
        if commits.is_none() {
            self.no_command_route("read the history", || {
                if options.history == ReadRoute::Command {
                    "the read is set to the command-line route, which is turned off".to_string()
                } else {
                    why.unwrap_or_else(|| {
                        "this history cannot be read yet (a replaced or grafted commit, a commit that is missing, a \
                         commit message in another encoding, or a setting that changes what Git shows)"
                            .to_string()
                    })
                }
            })?;
        }
        let mut commits = match commits {
            Some(commits) => commits,
            None => self.history_command(location, &tip, skip, wanted)?,
        };
        let has_next = commits.len() > page_size;
        commits.truncate(page_size);
        Ok(StreamPage { number: page, items: commits, has_next })
    }

    /// `git log` for History on the command route (C#: `StreamHistoryAsync`), `count` commits after `skip`.
    pub fn history_command(
        &self,
        location: &RepositoryLocation,
        tip: &str,
        skip: usize,
        count: usize,
    ) -> Result<Vec<Commit>> {
        ensure_object_id(tip)?;
        let mut args: Vec<String> =
            ["log", "-z", "--no-notes", "--format=%H%x00%P%x00%an%x00%aI%x00%s", "--encoding=UTF-8"]
                .iter()
                .map(|s| s.to_string())
                .collect();
        if skip > 0 {
            args.push(format!("--skip={skip}"));
        }
        args.push(format!("--max-count={count}"));
        args.push(tip.to_string());
        args.push("--".into());
        let result = self.run_with(location.command_directory(), &args, &RunOptions::default())?;
        result.ensure_success(&[])?;
        Ok(parse_history(&result.output))
    }

    /// A full object ID as is, anything else through `rev-parse --verify --quiet <name>^{commit}`.
    pub(crate) fn resolve_commit(&self, location: &RepositoryLocation, tip: &str) -> Result<String> {
        if is_object_id(tip) {
            return Ok(tip.to_ascii_lowercase());
        }
        if self.is_native() {
            return match native::try_resolve_commit(self, location, tip) {
                Ok(Some(id)) => Ok(id),
                Ok(None) => Err(git_error(format!("{tip} is not a commit."), 1)),
                Err(why) => {
                    let why = why
                        .unwrap_or_else(|| "a replaced or grafted commit, or the repository cannot be opened".into());
                    Err(unsupported_error("read the history", format!("{tip} could not be resolved ({why})")))
                }
            };
        }
        let spec = format!("{tip}^{{commit}}");
        let result = self.run(location.command_directory(), &["rev-parse", "--verify", "--quiet", &spec])?;
        result.ensure_success(&[1])?;
        if result.exit_code != 0 {
            return Err(git_error(format!("{tip} is not a commit."), 1));
        }
        Ok(result.output.trim().to_string())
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
        crate::held_file::one_answer(self, location, "the files of a commit", || {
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
        let options = self.read_options();
        if options.commit_files != ReadRoute::Command && is_object_id(&commit) {
            match native::try_list_commit_files(self, location, &commit, parent.as_deref(), hidden) {
                Ok(Some(found)) => {
                    self.used("commit_files", true);
                    return Ok(found);
                }
                // an object that cannot be read is an error of the read, named, and not a reason to ask another route
                Err(message) => return Err(git_error(message, 128)),
                Ok(None) => {}
            }
        }
        self.used("commit_files", false);
        self.no_command_route("read the files of a commit", || {
            native::other_objects_in(self, location).unwrap_or_else(|| {
                "the comparison has renames that could pair either way, more candidates than the rename limit, or a \
                 setting (diff.orderFile) that is not reproduced yet"
                    .to_string()
            })
        })?;
        Ok((self.commit_files_command(location, &commit, parent.as_deref())?, Submodules::default()))
    }

    /// C#: `ListCommitFilesWithProcessAsync`. Without a parent, a root commit is compared with the empty tree and any
    /// other commit with its first parent.
    pub fn commit_files_command(
        &self,
        location: &RepositoryLocation,
        commit: &str,
        parent: Option<&str>,
    ) -> Result<Vec<CommitFile>> {
        ensure_object_id(commit)?;
        let first_parent;
        let parent = match parent {
            Some(parent) => Some(parent),
            None => {
                // `diff-tree` alone prints nothing for a merge: name the first parent.
                let spec = format!("{commit}^1");
                let result = self.run(location.command_directory(), &["rev-parse", "--verify", "--quiet", &spec])?;
                result.ensure_success(&[1])?;
                first_parent = result.output.trim().to_string();
                if result.exit_code == 0 { Some(first_parent.as_str()) } else { None }
            }
        };
        let args: Vec<&str> = match parent {
            None => {
                vec!["diff-tree", "--root", "--no-commit-id", "-r", "--name-status", "-z", "-M", "-l500", commit, "--"]
            }
            Some(parent) => {
                ensure_object_id(parent)?;
                vec!["diff", "--name-status", "-z", "-M", "-l500", parent, commit, "--"]
            }
        };
        let result = self.run(location.command_directory(), &args)?;
        result.ensure_success(&[])?;
        Ok(parse_name_status(&result.output))
    }
}
