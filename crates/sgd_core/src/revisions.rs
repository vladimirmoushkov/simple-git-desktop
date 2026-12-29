//! Rewriting local history: undo the last commit, squash consecutive commits, merge a branch fast-forward, and the
//! checks of a remote rewrite. Port of `GitRepository.Revisions.cs`.
//!
//! The push of a remote rewrite (`RewriteRemoteAsync`) goes through the transport module: `verify_remote_rewrite`
//! is the part of it that checks the checkout and the lease.

use crate::Git;
use crate::cancel::Cancel;
use crate::model::*;
use crate::parse::{ensure_object_id, lines, operation};
use crate::process::{RunOptions, git_error};
use crate::progress::Progress;
use crate::repository::require_worktree;
use crate::write_guard::WriteKind;
use anyhow::Result;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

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

/// C#: `ReplayCommit`.
struct ReplayCommit {
    tree: String,
    message: String,
    identity: Vec<(String, String)>,
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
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
        if self.is_native() {
            return self.in_write_lock(location, WriteKind::UndoCommit, &Cancel::new(), None, || {
                crate::native_write::undo_commit_agreed(self, location, branch, expected_head, agreed, &Cancel::new())
            });
        }
        self.in_write_lock(location, WriteKind::UndoCommit, &Cancel::new(), None, || {
            let directory = self.verify_checkout(location, branch, expected_head)?;
            let message = self.read_messages(location, &[expected_head.to_string()], &Cancel::new())?.remove(0);
            let spec = format!("{expected_head}^1");
            let parent = self.run(&directory, &["rev-parse", "--verify", "--quiet", &spec])?;
            parent.ensure_success(&[1])?;
            let parent_id = (parent.exit_code == 0).then(|| parent.output.trim().to_string());
            let staged = self.undo_index_and_ref(location, &directory, branch, expected_head, parent_id.as_deref())?;
            Ok(UndoCommitResult { message, staged })
        })
    }

    /// C#: `UndoIndexAndRefAsync`: builds the new index next to the real one, holds `index.lock` while the branch
    /// moves, then installs the index (restoring the branch if that fails).
    fn undo_index_and_ref(
        &self,
        location: &RepositoryLocation,
        directory: &Path,
        branch: &str,
        expected_head: &str,
        parent: Option<&str>,
    ) -> Result<bool> {
        let index = location.git_directory.join("index");
        let index_lock = location.git_directory.join("index.lock");
        let prepared = location.git_directory.join(format!("worktree-client-undo-{}.index", unique_name()));
        let mut owns_lock = false;
        let mut keep_staged = false;
        let result = (|| -> Result<bool> {
            {
                let mut locked = create_lock(&index_lock)?;
                owns_lock = true;
                let active = self.run(directory, &["symbolic-ref", "--quiet", "HEAD"])?;
                if active.exit_code != 0
                    || active.output.trim() != format!("refs/heads/{branch}")
                    || operation(&location.git_directory)?.is_some()
                {
                    return Err(git_error("The selected checkout changed before undo could update the index.", 1));
                }
                let existing = self.run(
                    directory,
                    &["diff", "--cached", "--quiet", "--no-ext-diff", "--ita-invisible-in-index", expected_head, "--"],
                )?;
                existing.ensure_success(&[1])?;
                keep_staged = existing.exit_code == 1;
                if !keep_staged {
                    if index.is_file() {
                        std::fs::copy(&index, &prepared)?;
                    }
                    let args = match parent {
                        None => strings(&["read-tree", "--empty"]),
                        Some(parent) => strings(&["read-tree", "--reset", parent]),
                    };
                    let options = RunOptions { index_file: Some(prepared.clone()), ..Default::default() };
                    self.run_write(directory, &args, &options)?.ensure_success(&[])?;
                    let mut input = std::fs::File::open(&prepared)?;
                    std::io::copy(&mut input, &mut locked)?;
                    locked.flush()?;
                }

                let orig = strings(&["update-ref", "-m", "save commit before undo", "ORIG_HEAD", expected_head]);
                self.run_mutation(directory, &orig, false, None)?;
                match parent {
                    None => {
                        let delete = strings(&["update-ref", "-d", &format!("refs/heads/{branch}"), expected_head]);
                        self.run_mutation(directory, &delete, false, None)?;
                    }
                    Some(parent) => self.update_branch(directory, branch, parent, expected_head, "undo last commit")?,
                }
            }

            if !keep_staged {
                match std::fs::rename(&index_lock, &index) {
                    Ok(()) => owns_lock = false,
                    Err(error) => {
                        // id-lint: as long as the id beside it
                        let zeros = "0".repeat(expected_head.len());
                        let restored = self.update_branch(
                            directory,
                            branch,
                            expected_head,
                            parent.unwrap_or(&zeros),
                            "restore commit after undo index update failed",
                        );
                        return Err(match restored {
                            Ok(()) => anyhow::Error::new(error)
                                .context("Git could not install the new index. The original branch tip was restored."),
                            Err(rollback) => anyhow::Error::new(error).context(format!(
                                "Git could not install the new index or restore the original branch tip. Refresh before continuing. ({rollback})"
                            )),
                        });
                    }
                }
            }
            Ok(keep_staged)
        })();
        if owns_lock {
            let _ = std::fs::remove_file(&index_lock);
        }
        let _ = std::fs::remove_file(&prepared);
        result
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
        if self.is_native() {
            let found = crate::native_picks::read_messages(self, location, commits).map_err(|decline| {
                crate::process::unsupported_error("read the commit messages", decline.to_string())
            })?;
            cancel.check()?;
            return found
                .into_iter()
                .map(|message| {
                    message.ok_or_else(|| git_error("Git could not read one of the selected commit messages.", 1))
                })
                .collect();
        }
        let mut args = strings(&["log", "--no-walk=unsorted", "--no-notes", "--format=%H%x00%B", "-z"]);
        args.extend(commits.iter().cloned());
        args.push("--".into());
        let result = self.run_with(location.command_directory(), &args, &RunOptions::default())?;
        cancel.check()?;
        result.ensure_success(&[])?;
        let fields: Vec<&str> = result.output.split('\0').collect();
        let mut messages: HashMap<String, String> = HashMap::new();
        let mut index = 0;
        while index + 1 < fields.len() && !fields[index].is_empty() {
            messages.insert(
                fields[index].to_ascii_lowercase(),
                fields[index + 1].trim_end_matches(['\r', '\n']).to_string(),
            );
            index += 2;
        }
        commits
            .iter()
            .map(|id| {
                messages
                    .get(&id.to_ascii_lowercase())
                    .cloned()
                    .ok_or_else(|| git_error("Git could not read one of the selected commit messages.", 1))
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
    /// nothing is changed. (A Git program's squash cannot be stopped.)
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
        if self.is_native() {
            return self
                .in_write_lock(location, WriteKind::Squash, &Cancel::new(), None, || {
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
                .map(|_| ());
        }
        self.in_write_lock(location, WriteKind::Squash, &Cancel::new(), None, || {
            let directory = self.verify_checkout(location, branch, expected_head)?;
            let mut args = strings(&["rev-list", "--no-walk=unsorted", "--parents"]);
            args.extend(commits.iter().cloned());
            args.push("--".into());
            let selection = self.run_with(&directory, &args, &RunOptions::default())?;
            selection.ensure_success(&[])?;
            let rows: Vec<Vec<&str>> = lines(&selection.output)
                .into_iter()
                .map(|row| row.split(' ').filter(|p| !p.is_empty()).collect())
                .collect();
            let consecutive = || git_error("Select consecutive commits without merge commits.", 1);
            if rows.len() != commits.len() || rows.iter().any(|row| row.is_empty() || row.len() > 2) {
                return Err(consecutive());
            }
            let mut links: HashMap<String, Option<String>> = HashMap::new();
            for row in &rows {
                if links.insert(row[0].to_ascii_lowercase(), row.get(1).map(|p| p.to_string())).is_some() {
                    anyhow::bail!("An item with the same key has already been added.");
                }
            }
            let parents: Vec<String> = links.values().flatten().map(|parent| parent.to_ascii_lowercase()).collect();
            let tips: Vec<&str> =
                rows.iter().map(|row| row[0]).filter(|id| !parents.contains(&id.to_ascii_lowercase())).collect();
            if tips.len() != 1 {
                return Err(consecutive());
            }

            let newest = tips[0].to_string();
            let mut parent: Option<String> = Some(newest.clone());
            let mut walked = 0;
            while let Some(current) = &parent
                && let Some(previous) = links.get(&current.to_ascii_lowercase())
            {
                parent = previous.clone();
                walked += 1;
            }
            if walked != commits.len() {
                return Err(consecutive());
            }
            let replay = self.read_replay_tail(&directory, &newest, expected_head)?;

            let sign = self.run(&directory, &["config", "--type=bool", "--get", "commit.gpgsign"])?;
            sign.ensure_success(&[1])?;
            // The identity goes through the environment, not `git -c user.name=…`: a `-c` value keeps every line
            // after a newline as a new configuration entry (see `commit` in `repository.rs`).
            let author_environment: Vec<(String, String)> = match identity.filter(|i| i.is_complete()) {
                Some(identity) => [
                    ("GIT_AUTHOR_NAME", identity.name.as_str()),
                    ("GIT_AUTHOR_EMAIL", identity.email.as_str()),
                    ("GIT_COMMITTER_NAME", identity.name.as_str()),
                    ("GIT_COMMITTER_EMAIL", identity.email.as_str()),
                ]
                .into_iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
                None => vec![],
            };
            let signed = sign.output.trim() == "true";
            let mut created = self.write_tree_commit(
                &directory,
                &format!("{newest}^{{tree}}"),
                parent.as_deref(),
                message,
                signed,
                &author_environment,
            )?;
            for commit in replay.iter().rev() {
                created = self.write_tree_commit(
                    &directory,
                    &commit.tree,
                    Some(&created),
                    &commit.message,
                    signed,
                    &commit.identity,
                )?;
            }
            self.update_branch(&directory, branch, &created, expected_head, "squash selected commits")
        })
    }

    /// C#: `ReadReplayTailAsync`: the commits after the squashed ones, newest first, on a linear first-parent line.
    fn read_replay_tail(&self, directory: &Path, newest: &str, expected_head: &str) -> Result<Vec<ReplayCommit>> {
        if newest == expected_head {
            return Ok(vec![]);
        }
        let ancestor = self.run(directory, &["merge-base", "--is-ancestor", newest, expected_head])?;
        if ancestor.exit_code == 1 {
            return Err(git_error("Select commits from the current branch.", 1));
        }
        ancestor.ensure_success(&[])?;

        let format = "--format=%H%x00%P%x00%T%x00%an%x00%ae%x00%aI%x00%cn%x00%ce%x00%cI%x00%B";
        let range = format!("{newest}..{expected_head}");
        let history = self
            .run(directory, &["log", "--first-parent", "--no-notes", "--encoding=UTF-8", "-z", format, &range, "--"])?;
        history.ensure_success(&[])?;
        let fields: Vec<&str> = history.output.split('\0').collect();
        if fields.len() < 11 || !(fields.len() - 1).is_multiple_of(10) {
            return Err(git_error("Git could not read the commits following the squash selection.", 1));
        }

        let mut result = Vec::new();
        let mut next = expected_head.to_string();
        let mut index = 0;
        while index + 10 < fields.len() {
            let id = fields[index];
            let parent = fields[index + 1];
            if id != next || parent.is_empty() || parent.contains(' ') {
                return Err(git_error(
                    "Squash across a merge is available only on a linear part of the current branch.",
                    1,
                ));
            }
            let variable = |name: &str, value: &str| (name.to_string(), value.to_string());
            result.push(ReplayCommit {
                tree: fields[index + 2].to_string(),
                message: fields[index + 9].to_string(),
                identity: vec![
                    variable("GIT_AUTHOR_NAME", fields[index + 3]),
                    variable("GIT_AUTHOR_EMAIL", fields[index + 4]),
                    variable("GIT_AUTHOR_DATE", fields[index + 5]),
                    variable("GIT_COMMITTER_NAME", fields[index + 6]),
                    variable("GIT_COMMITTER_EMAIL", fields[index + 7]),
                    variable("GIT_COMMITTER_DATE", fields[index + 8]),
                ],
            });
            next = parent.to_string();
            index += 10;
        }
        if next != newest {
            return Err(git_error("Select commits on the first-parent history of the current branch.", 1));
        }
        Ok(result)
    }

    /// C#: `WriteTreeCommitAsync`: `git commit-tree <tree> [-p parent] [-S] -F -` with the message on standard input.
    #[allow(clippy::too_many_arguments)]
    fn write_tree_commit(
        &self,
        directory: &Path,
        tree: &str,
        parent: Option<&str>,
        message: &str,
        signed: bool,
        environment: &[(String, String)],
    ) -> Result<String> {
        let mut args: Vec<String> = ["commit-tree".to_string(), tree.to_string()].into();
        if let Some(parent) = parent {
            args.extend(["-p".to_string(), parent.to_string()]);
        }
        if signed {
            args.push("-S".into());
        }
        args.extend(["-F".to_string(), "-".to_string()]);
        let options = RunOptions {
            input: Some(message.as_bytes().to_vec()),
            environment: environment.to_vec(),
            ..Default::default()
        };
        let created = self.run_write(directory, &args, &options)?;
        created.ensure_success(&[])?;
        Ok(created.output.trim().to_string())
    }

    /// `git merge --ff --no-edit -- <source>` (by its long name where `name_of_branch` says so) into the checked-out
    /// `branch`; `source` is a local branch or an upstream ([`MergeSource`]). C#: `MergeBranchAsync`, both
    /// variants. `cancel` applies only while waiting for another write to the repository. With `progress` Git runs
    /// with `--progress` and reports "Updating files" (a local write: the reports say that it cannot be cancelled).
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

    /// As `merge_branch`; also returns the notices of files the built-in engine could not handle and left as they are (Git
    /// prints them as warnings and goes on). Empty with Git.
    pub fn merge_branch_noticing<'a>(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        expected_head: &str,
        source: impl Into<MergeSource<'a>>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        let source = source.into();
        if self.is_native() {
            let words = crate::native_write::declined::MERGE;
            return self
                .in_write_lock_with_large_files(location, WriteKind::Merge, cancel, progress, |round| {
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
                .map_err(|error| crate::native_write::declined::in_words(error, words));
        }
        self.in_write_lock_with_progress(location, WriteKind::Merge, cancel, progress, None, || {
            let directory = self.verify_checkout(location, branch, expected_head)?;
            let mut args = strings(&["merge"]);
            if progress.is_some() {
                args.push("--progress".into());
            }
            let repo = git2::Repository::open(&directory)?;
            let name = match source {
                MergeSource::Branch(name) => crate::native_write::merge_state::name_of_branch(&repo, name),
                MergeSource::RemoteTracking { reference, expected } => {
                    if repo.refname_to_id(reference).ok().map(|id| id.to_string()).as_deref() != Some(expected) {
                        return Err(git_error(format!("{reference} has changed; nothing was changed"), 1));
                    }
                    crate::native_write::merge_state::name_of_tracked(&repo, reference)
                }
            };
            args.extend(strings(&["--ff", "--no-edit", "--", &name]));
            self.run_local_write(location, &directory, &args, progress, &[])
        })
        .map(|()| Vec::new())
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

        let expected_commit = if self.is_native() {
            crate::native_picks::rev_parse_commit(self, &directory, &upstream.tracking_ref)
                .map_err(|decline| crate::process::unsupported_error("read the remote branch", decline.to_string()))?
                .ok_or_else(|| git_error("Fetch the remote branch before preparing a rewrite.", 1))?
        } else {
            let spec = format!("{}^{{commit}}", upstream.tracking_ref);
            let expected = self.run(&directory, &["rev-parse", "--verify", "--quiet", &spec])?;
            if expected.exit_code == 1 {
                return Err(git_error("Fetch the remote branch before preparing a rewrite.", 1));
            }
            expected.ensure_success(&[])?;
            expected.output.trim().to_string()
        };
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

    /// The checks `RewriteRemoteAsync` makes before it pushes (under the write lock, which the caller holds): the
    /// checkout is on the rewrite's branch at its local commit, the upstream is still what was prepared, and the
    /// difference is small. Returns the checkout's folder. The push itself, `git push --force-with-lease=<ref>:<id>
    /// -- <remote> <commit>:<ref>`, belongs to the transport module.
    pub(crate) fn verify_remote_rewrite(
        &self,
        location: &RepositoryLocation,
        rewrite: &RemoteRewrite,
    ) -> Result<PathBuf> {
        ensure_object_id(&rewrite.expected_remote_commit)?;
        let directory = self.verify_checkout(location, &rewrite.branch, &rewrite.local_commit)?;
        let upstream = self.find_upstream(&directory, &rewrite.branch)?;
        let changed = || git_error("The upstream changed. Review the current target before rewriting it.", 1);
        let Some(upstream) = upstream else { return Err(changed()) };
        if upstream.remote == "."
            || upstream.remote != rewrite.remote
            || upstream.remote_ref != rewrite.remote_ref
            || self.read_push_url(&directory, &rewrite.remote)? != rewrite.push_url
        {
            return Err(changed());
        }
        self.require_small_rewrite(&directory, &rewrite.local_commit, &rewrite.expected_remote_commit)?;
        Ok(directory)
    }

    /// C#: `RequireSmallRewriteAsync`.
    pub(crate) fn require_small_rewrite(&self, directory: &Path, local: &str, remote: &str) -> Result<()> {
        if self.is_native() {
            let (ahead, behind) =
                crate::native_picks::divergence(self, directory, local, remote, MAXIMUM_REWRITE_DIVERGENCE).map_err(
                    |decline| {
                        crate::process::unsupported_error("check how far a remote rewrite reaches", decline.to_string())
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
            return Ok(());
        }
        let max = format!("--max-count={}", MAXIMUM_REWRITE_DIVERGENCE * 2 + 1);
        let range = format!("{local}...{remote}");
        let result = self.run(directory, &["rev-list", "--left-right", &max, &range, "--"])?;
        result.ensure_success(&[])?;
        let commits = lines(&result.output);
        let ahead = commits.iter().filter(|row| row.starts_with('<')).count() as i64;
        let behind = commits.iter().filter(|row| row.starts_with('>')).count() as i64;
        if !is_small_remote_rewrite(ahead, behind) {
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
        if self.is_native() {
            let urls = crate::native_picks::push_urls(self, directory, remote)
                .map_err(|decline| crate::process::unsupported_error("read the push URL", decline.to_string()))?;
            if urls.len() != 1 {
                return Err(git_error("Remote rewrite requires a single push URL.", 1));
            }
            return Ok(urls.into_iter().next().unwrap_or_default());
        }
        let result = self.run(directory, &["remote", "get-url", "--push", "--all", "--", remote])?;
        result.ensure_success(&[])?;
        let urls = lines(&result.output);
        if urls.len() != 1 {
            return Err(git_error("Remote rewrite requires a single push URL.", 1));
        }
        Ok(urls[0].to_string())
    }

    /// The upstream of `branch`: its tracking reference, remote and the branch it follows there; None without one.
    /// C#: `FindUpstreamAsync`.
    pub(crate) fn find_upstream(&self, directory: &Path, branch: &str) -> Result<Option<Upstream>> {
        if self.is_native() {
            return crate::native_picks::upstream(self, directory, branch)
                .map_err(|decline| crate::process::unsupported_error("read the upstream", decline.to_string()));
        }
        let reference = format!("refs/heads/{branch}");
        let result = self.run(
            directory,
            &[
                "for-each-ref",
                "--format=%(refname)%00%(upstream)%00%(upstream:remotename)%00%(upstream:remoteref)",
                &reference,
            ],
        )?;
        result.ensure_success(&[])?;
        let row = lines(&result.output)
            .into_iter()
            .map(|line| line.split('\0').collect::<Vec<_>>())
            .find(|row| row.len() == 4 && row[0] == reference);
        Ok(row.filter(|row| !row[2].is_empty() && row[3].starts_with("refs/heads/")).map(|row| Upstream {
            tracking_ref: row[1].to_string(),
            remote: row[2].to_string(),
            remote_ref: row[3].to_string(),
        }))
    }

    /// Checks that the checkout is on `branch` at `expected_head` with no operation in progress and returns its
    /// folder. C#: `VerifyCheckoutAsync`.
    pub(crate) fn verify_checkout(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        expected_head: &str,
    ) -> Result<PathBuf> {
        ensure_object_id(expected_head)?;
        let directory = require_worktree(location)?;
        let on_branch = if self.is_native() {
            let repo = git2::Repository::open(&directory)
                .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
            let head = repo.find_reference("HEAD").ok();
            head.and_then(|head| head.symbolic_target().ok().flatten().map(str::to_string)).as_deref()
                == Some(format!("refs/heads/{branch}").as_str())
        } else {
            let head = self.run(&directory, &["symbolic-ref", "--quiet", "HEAD"])?;
            head.exit_code == 0 && head.output.trim() == format!("refs/heads/{branch}")
        };
        if !on_branch
            || self.resolve_tip(location)?.as_deref() != Some(expected_head)
            || operation(&location.git_directory)?.is_some()
        {
            return Err(git_error(
                "The selected branch or HEAD changed, or Git has an operation in progress. Refresh and try again.",
                1,
            ));
        }
        Ok(directory)
    }

    /// `git update-ref -m <reason> refs/heads/<branch> <new> <expected>`. C#: `UpdateBranchAsync`.
    pub(crate) fn update_branch(
        &self,
        directory: &Path,
        branch: &str,
        new_head: &str,
        expected_head: &str,
        reason: &str,
    ) -> Result<()> {
        ensure_object_id(new_head)?;
        let args = strings(&["update-ref", "-m", reason, &format!("refs/heads/{branch}"), new_head, expected_head]);
        self.run_mutation(directory, &args, false, None)
    }
}

/// A name that is unique to this call (C#: `Guid.NewGuid().ToString("N")`).
pub(crate) fn unique_name() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{:x}{:x}{:x}", std::process::id(), nanos, COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// Creates `index.lock` exclusively (C#: `FileMode.CreateNew`, `FileShare.None`).
fn create_lock(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    options.open(path)
}
