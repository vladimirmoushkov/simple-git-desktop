//! History reads of `Git`: pages of commits and the files of a commit. Split out of `lib.rs` without a change of
//! behaviour.

use crate::Git;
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
        let page_size = page_size.max(1);
        let tip = self.resolve_commit(location, tip)?;
        let skip = page * page_size;
        let wanted = page_size + 1; // one more than the page tells whether there is a next page
        let options = self.read_options();

        let mut commits: Option<Vec<Commit>> = None;
        if options.history != ReadRoute::Command
            && tip.len() == 40
            && skip + wanted <= native::RECENT_HISTORY_LIMIT
            && let Some(recent) = native::try_read_recent_history(self, location, &tip)
            && (recent.commits.len() >= skip + wanted || recent.complete)
        {
            commits = Some(recent.commits.into_iter().skip(skip).take(wanted).collect());
        }
        self.used("history", commits.is_some());
        if commits.is_none() {
            self.no_command_route("history", || {
                if options.history == ReadRoute::Command {
                    "the read was forced onto the command route".to_string()
                } else if skip + wanted > native::RECENT_HISTORY_LIMIT {
                    format!(
                        "the built-in engine reads the newest {} commits; older ones need a Git program",
                        native::RECENT_HISTORY_LIMIT
                    )
                } else {
                    "this history cannot be read in-process (a replaced or grafted commit, a commit message in another \
                     encoding, or a setting that changes what Git shows)"
                        .to_string()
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
    fn resolve_commit(&self, location: &RepositoryLocation, tip: &str) -> Result<String> {
        if is_object_id(tip) {
            return Ok(tip.to_ascii_lowercase());
        }
        self.no_command_route("history", || {
            format!("{tip} is not a commit ID, and the built-in engine does not resolve names or revisions yet")
        })?;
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
        let commit = self.resolve_commit(location, commit)?;
        let parent = match parent {
            Some(parent) => Some(self.resolve_commit(location, parent)?),
            None => None,
        };
        let options = self.read_options();
        // C#: CommitFilesRoute. A warm helper answers in milliseconds on any repository size; without one, small
        // repositories are answered in-process and larger ones start the helper (one process start, like the
        // command line, and the following selections are cheap).
        let route = match options.commit_files {
            ReadRoute::Auto => {
                if self.inner.helpers.is_warm(location) {
                    ReadRoute::Helper
                } else if location.worktree_path.is_some()
                    && native::read_index_header(&location.git_directory.join("index"))
                        .is_some_and(|(_, count)| count <= options.native_status_entry_limit)
                {
                    ReadRoute::Native
                } else {
                    ReadRoute::Helper
                }
            }
            route => route,
        };
        if route == ReadRoute::Native
            && commit.len() == 40
            && let Some(files) = native::try_list_commit_files(self, location, &commit, parent.as_deref())
        {
            self.used("commit_files", true);
            return Ok(files);
        }
        // The helper is a Git process: the built-in engine never starts one.
        if matches!(route, ReadRoute::Native | ReadRoute::Helper)
            && !self.is_native()
            && let Some(files) = self.commit_files_helper(location, &commit, parent.as_deref())
        {
            self.used_route("commit_files", "helper");
            return Ok(files);
        }
        self.used("commit_files", false);
        self.no_command_route("the files of a commit", || {
            if location.worktree_path.is_none() {
                "a bare repository's commit files are not read in-process yet".to_string()
            } else if native::read_index_header(&location.git_directory.join("index"))
                .is_none_or(|(_, count)| count > options.native_status_entry_limit)
            {
                format!(
                    "the index has more than the {} entries the built-in comparison reads",
                    options.native_status_entry_limit
                )
            } else {
                "the comparison needs rename pairing, a submodule or a setting the built-in comparison does not \
                 reproduce"
                    .to_string()
            }
        })?;
        self.commit_files_command(location, &commit, parent.as_deref())
    }

    /// C#: `TryListCommitFilesWithHelperAsync`. A parent that is not given is the first parent, read from the commit
    /// object (the command route names it the same way); the helper compares like `git diff A B`, which differs from
    /// plumbing only through some settings and submodule rules, so those cases are left to the command line.
    fn commit_files_helper(
        &self,
        location: &RepositoryLocation,
        commit: &str,
        parent: Option<&str>,
    ) -> Option<Vec<CommitFile>> {
        if !is_object_id(commit) {
            return None;
        }
        let first_parent;
        let parent = match parent {
            Some(parent) => Some(parent),
            None => {
                first_parent = native::first_parent(self, location, commit)?;
                first_parent.as_deref()
            }
        };
        if parent.is_some() && !native::porcelain_diff_matches_plumbing(self, location) {
            return None;
        }
        let commit = commit.to_ascii_lowercase();
        let parent = parent.map(str::to_ascii_lowercase);
        let changes =
            self.inner.helpers.try_use(self, location, |helper| helper.changes(&commit, parent.as_deref()))?;
        if parent.is_some() && changes.iter().any(|c| c.source_mode == "160000" || c.target_mode == "160000") {
            return None;
        }
        Some(changes.into_iter().map(|c| CommitFile { path: c.path, old_path: c.old_path, code: c.status }).collect())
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
