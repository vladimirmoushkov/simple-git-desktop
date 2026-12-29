//! Stashes: list, push, apply (with or without dropping), drop, and a stash's files and comparisons. Port of
//! `GitRepository.Stash.cs`. Writes run under the repository's write lock; apply and drop first check that
//! `stash@{n}` is still the commit the caller saw.

use crate::Git;
use crate::cancel::Cancel;
use crate::ignored_submodules::Hidden;
use crate::model::*;
use crate::native::{ReadRoute, file_stamp};
use crate::native_write::declined;
use crate::object_id::Format;
use crate::parse::{ensure_object_id, lines, operation};
use crate::process::{GitResult, git_error};
use crate::progress::Progress;
use crate::repository::require_worktree;
use crate::write_guard::WriteKind;
use anyhow::Result;
use std::collections::HashSet;
use std::path::Path;

/// What every stash write says when `stash@{n}` is no longer the stash the caller saw.
pub const STASH_LIST_CHANGED: &str = "The stash list changed. Try again.";

/// The log format of the stash list: id, reflog subject, committer time and parents, NUL separated (`-z`).
const STASH_FORMAT: &str = "--format=%H%x00%gs%x00%ct%x00%P";

impl Git {
    /// A cheap fingerprint of the stash list (the stash reference, its reflog and packed references: sizes and write
    /// times, no Git process). Equal fingerprints mean `stashes` returns the same list (C#: `ReadStashStamp`).
    pub fn read_stash_stamp(&self, location: &RepositoryLocation) -> String {
        crate::ref_store::files::stash_stamp_files(&location.common_directory)
            .iter()
            .map(|file| file_stamp(file))
            .collect::<Vec<_>>()
            .join("|")
    }

    /// The repository's stashes, newest first (`git stash list`; C#: `ListStashesAsync`). Empty for a bare
    /// repository.
    pub fn stashes(&self, location: &RepositoryLocation) -> Result<Vec<StashEntry>> {
        // a named step where a test makes the read fail or panic (`native_write::set_failpoint`)
        crate::native_write::failpoint("read:stashes")?;
        let Some(directory) = &location.worktree_path else { return Ok(vec![]) };
        // Git lists the stash from its reflog. With the files backend and no reflog there is nothing to list (Git prints
        // nothing even when refs/stash itself exists), so no process is needed: the common case of a repository that
        // never stashed.
        if !crate::ref_store::has_tables(&location.common_directory)
            && !location.common_directory.join("logs").join("refs").join("stash").is_file()
        {
            return Ok(vec![]);
        }
        if self.is_native() && crate::ref_store::uses_tables(&location.common_directory)? {
            self.used("stash", true);
            return crate::held_file::one_answer(self, location, "the stash list", || self.stashes_in_table(location));
        }
        if self.read_options().stash != ReadRoute::Command
            && let Some(native) = self.try_read_stash_list(location)
        {
            self.used("stash", true);
            return Ok(parse_stash_list(&native));
        }
        self.used("stash", false);
        self.no_command_route("read the stash list", || {
            match crate::held_file::read(location.common_directory.join("packed-refs")) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    format!("packed-refs cannot be read ({error})")
                }
                _ => "the repository uses a feature that is not followed yet (replaced or grafted commits, or an unusual reflog)".to_string(),
            }
        })?;
        let result = self.run(directory, &["stash", "list", "-z", "--no-show-signature", STASH_FORMAT])?;
        result.ensure_success(&[])?;
        Ok(parse_stash_list(&result.output))
    }

    /// The stashes of a repository with its references in a table: the log of `refs/stash` there. What cannot be read, or
    /// Git could read otherwise (replaced or grafted commits), is an error by its name, never an empty list.
    fn stashes_in_table(&self, location: &RepositoryLocation) -> Result<Vec<StashEntry>> {
        let common = &location.common_directory;
        let refuse = |why: String| git_error(format!("fatal: the stash list cannot be read: {why}"), 128);
        let lease = self
            .engine()
            .open(self, location.command_directory(), location)
            .ok_or_else(|| refuse("the repository cannot be opened".into()))?;
        let repo = lease.repository();
        let why = |error: git2::Error| refuse(error.message().to_string());
        let ids = Format::of(repo).map_err(why)?;
        if self.standard_attribute_files().is_none() {
            return Err(refuse("the environment changes what Git reads".into()));
        }
        if common.join("info").join("grafts").is_file() {
            return Err(refuse("the repository has grafted commits".into()));
        }
        if let Some(why) = crate::ref_store::why_replaced(repo, "the repository has replaced commits") {
            return Err(refuse(why));
        }
        // Git walks the log of an existing refs/stash only
        if git2::reftable_read(common, ids.to_git2(), b"refs/stash").map_err(why)?.is_none() {
            return Ok(vec![]);
        }
        let mut output = String::new();
        for line in git2::reftable_read_log(common, ids.to_git2(), b"refs/stash").map_err(why)? {
            let commit = repo.find_commit(line.new).map_err(why)?;
            let subject = std::str::from_utf8(line.message.trim_ascii_end())
                .map_err(|_| refuse(format!("the message of {} is not UTF-8 text", line.new)))?;
            add_stash(&mut output, &commit, subject);
        }
        Ok(parse_stash_list(&output))
    }

    /// What `git stash list -z --format=%H%x00%gs%x00%ct%x00%P` prints, read in-process: the stash reflog
    /// (`logs/refs/stash`, newest entry last in the file, first in the list) and each entry's commit (committer time
    /// and parents, through libgit2). None where Git could answer differently: the reftable backend, replace
    /// references, grafts, environment variables that change what Git reads, an entry without a
    /// commit (C#: `TryReadStashList`).
    pub(crate) fn try_read_stash_list(&self, location: &RepositoryLocation) -> Option<String> {
        let common = &location.common_directory;
        let log = common.join("logs").join("refs").join("stash");
        let packed = common.join("packed-refs");
        let packed_text = match crate::held_file::read(&packed) {
            // (a branch name in it need not be UTF-8)
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(_) => return None,
        };
        let packed_has = |matches: fn(&str) -> bool| packed_text.lines().any(matches);
        let replace = common.join("refs").join("replace");
        if self.standard_attribute_files().is_none()
            || crate::ref_store::has_tables(common)
            || common.join("info").join("grafts").is_file()
        {
            return None;
        }
        let has_replacements = replace.is_dir()
            && std::fs::read_dir(&replace).is_ok_and(|mut entries| entries.next().is_some())
            || packed_has(|line| line.contains(" refs/replace/"));
        if !log.is_file() {
            return Some(String::new());
        }
        // Git walks the reflog of an existing refs/stash only.
        if !common.join("refs").join("stash").is_file() && !packed_has(|line| line.ends_with(" refs/stash")) {
            // Without the reference Git lists none: a stash that was being made when the process was killed (its changes are
            // still in the working folder), or the last one, being dropped. `packed-refs` is read again, for a `git gc` that
            // has packed the reference since.
            let missing =
                |path: &Path| path.symlink_metadata().is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
            let packed_since = match crate::held_file::read(&packed) {
                Ok(bytes) => String::from_utf8_lossy(&bytes).lines().any(|line| line.ends_with(" refs/stash")),
                Err(error) => error.kind() != std::io::ErrorKind::NotFound,
            };
            return (missing(&common.join("refs").join("stash")) && !packed_since).then(String::new);
        }
        let text = String::from_utf8(crate::held_file::read(&log).ok()?).ok()?;
        let entries: Vec<&str> = text.split('\n').filter(|line| !line.is_empty()).collect();
        let lease = self.engine().open(self, location.command_directory(), location)?;
        let repo = lease.repository();
        if has_replacements && crate::ref_store::replaces_an_object(repo) {
            return None;
        }
        let ids = Format::of(repo).ok()?;
        let mut output = String::new();
        for line in entries.iter().rev() {
            // "<old> <new> <committer> <time> <zone>\t<message>"
            let (_, id, _) = ids.reflog_ids(line).filter(|(_, _, rest)| rest.starts_with(' '))?;
            if !ids.is_written_id(id) || id == ids.zero_hex() {
                return None;
            }
            let commit = repo.find_commit(ids.parse(id).ok()?).ok()?;
            let subject = line.find('\t').map_or("", |tab| &line[tab + 1..]);
            add_stash(&mut output, &commit, subject);
        }
        Some(output)
    }

    /// `git stash push [--include-untracked] [-m message]`. "No local changes to save" is a result (`created` false),
    /// not an error. (C#: `StashAsync`.)
    pub fn stash(
        &self,
        location: &RepositoryLocation,
        message: Option<&str>,
        include_untracked: bool,
        cancel: &Cancel,
    ) -> Result<StashPushResult> {
        self.stash_with_progress(location, message, include_untracked, None, cancel)
    }

    /// [`Git::stash`] that says how far it is while the contents of changed Git LFS files are stored
    /// ([`Progress::STORING_LARGE_FILES`]). `cancel` is heard until the stash is made.
    pub fn stash_with_progress(
        &self,
        location: &RepositoryLocation,
        message: Option<&str>,
        include_untracked: bool,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<StashPushResult> {
        self.in_write_lock(location, WriteKind::Stash, cancel, None, || {
            let directory = require_worktree(location)?;
            if let Some(operation) = operation(&location.git_directory)? {
                return Err(git_error(format!("{operation}. Finish it before stashing."), 1));
            }
            if self.is_native() {
                let message = message.map(str::trim).filter(|m| !m.is_empty());
                return crate::native_stash_push::push(self, location, message, include_untracked, progress, cancel);
            }
            let before = self.stash_tip(&directory)?;
            let mut args: Vec<String> = vec!["stash".into(), "push".into()];
            if include_untracked {
                args.push("--include-untracked".into());
            }
            if let Some(message) = message.filter(|m| !m.trim().is_empty()) {
                args.push("--message".into());
                args.push(message.trim().to_string());
            }
            let result = self.run_with(&directory, &args, &writes())?;
            result.ensure_success(&[])?;
            let said = format!("{}\n{}", result.output, result.error);
            let left =
                said.lines().filter_map(|line| line.strip_prefix("Ignoring path ")).map(str::to_string).collect();
            let after = self.stash_tip(&directory)?;
            let with_a_git = Vec::new();
            Ok(match after {
                Some(id) if Some(&id) != before.as_ref() => {
                    StashPushResult { created: true, id: Some(id), left, with_a_git }
                }
                _ => StashPushResult { created: false, id: None, left, with_a_git },
            })
        })
    }

    /// Applies `stash` to the checkout as `git stash apply --index` does, after checking that `stash@{n}` is still that
    /// commit. When Git cannot restore the staged state ("conflicts in index") the changes are applied unstaged instead
    /// (`index_restored` false). Conflicts are a result with the unmerged paths, and the stash is kept. With `drop` the
    /// stash is dropped after a clean apply (checked by commit ID again). Git's refusals (local changes or untracked
    /// files in the way) are errors and change nothing it did not report (C#: `ApplyStashAsync`).
    pub fn apply_stash(
        &self,
        location: &RepositoryLocation,
        stash: &StashEntry,
        drop: bool,
        cancel: &Cancel,
    ) -> Result<StashApplyResult> {
        self.apply_stash_with_progress(location, stash, drop, None, cancel)
    }

    /// As `apply_stash`; `progress` hears how far the download of the large files is that the stash needs and that are not
    /// here. (Nothing else is reported.)
    pub fn apply_stash_with_progress(
        &self,
        location: &RepositoryLocation,
        stash: &StashEntry,
        drop: bool,
        progress: Option<&dyn Fn(crate::progress::Progress)>,
        cancel: &Cancel,
    ) -> Result<StashApplyResult> {
        ensure_object_id(&stash.id)?;
        let checkout = || -> Result<_> {
            let directory = require_worktree(location)?;
            match operation(&location.git_directory)? {
                Some(operation) => Err(git_error(format!("{operation}. Finish it before applying a stash."), 1)),
                None => Ok(directory),
            }
        };
        if self.is_native() {
            return self
                .in_write_lock_with_large_files(location, WriteKind::ApplyStash, cancel, progress, |round| {
                    checkout()?;
                    crate::native_stash_apply::apply(self, location, stash, drop, cancel, round)
                })
                .map_err(|error| declined::in_words(error, declined::APPLY));
        }
        self.in_write_lock(location, WriteKind::ApplyStash, cancel, None, || {
            let directory = checkout()?;
            self.verify_stash(&directory, stash)?;
            if !self.unmerged_paths(&directory)?.is_empty() {
                return Err(git_error("Resolve the conflicts in this checkout before applying a stash.", 1));
            }
            let staged = self.has_staged_changes(&directory, stash)?;

            // Apply by commit ID: exactly the stash that was checked, whatever happens to the list meanwhile.
            let apply = |args: &[&str]| {
                let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
                self.run_with(&directory, &args, &writes())
            };
            let mut result = apply(&["stash", "apply", "--index", &stash.id])?;
            let mut index_restored = true;
            if result.exit_code != 0 && is_index_conflict(&result) {
                // The staged state cannot be restored on this index: apply the changes unstaged (Git left the checkout
                // as it was).
                index_restored = false;
                result = apply(&["stash", "apply", &stash.id])?;
            }
            if result.exit_code != 0 {
                let conflicts = self.unmerged_paths(&directory)?;
                if conflicts.is_empty() {
                    result.ensure_success(&[])?;
                }
                // With conflicts Git does not restore the index ("Index was not unstashed").
                return Ok(StashApplyResult {
                    index_restored: !staged,
                    conflicts,
                    dropped: false,
                    notices: Vec::new(),
                });
            }
            let dropped = drop && self.drop_if_current(&directory, stash, cancel)?;
            Ok(StashApplyResult {
                index_restored: index_restored || !staged,
                conflicts: Vec::new(),
                dropped,
                notices: Vec::new(),
            })
        })
    }

    /// Drops `stash` (`git stash drop stash@{n}`) after checking that it is still that commit (C#: `DropStashAsync`).
    pub fn drop_stash(&self, location: &RepositoryLocation, stash: &StashEntry, cancel: &Cancel) -> Result<()> {
        ensure_object_id(&stash.id)?;
        self.in_write_lock(location, WriteKind::DropStash, cancel, None, || {
            let directory = require_worktree(location)?;
            if !self.drop_if_current(&directory, stash, cancel)? {
                return Err(git_error(STASH_LIST_CHANGED, 1));
            }
            Ok(())
        })
    }

    /// Check the exact snapshot used for verification. A separate earlier lookup can already be stale.
    fn drop_if_current(&self, directory: &Path, stash: &StashEntry, cancel: &Cancel) -> Result<bool> {
        if self.is_native() {
            let location = self.open(directory)?;
            return crate::ref_store::stash_log::drop_entry(self, &location, stash.index, &stash.id, cancel);
        }
        let Some(expected) = remaining_stashes(self.stash_id_list(directory)?, stash.index, &stash.id) else {
            return Ok(false);
        };
        self.run_plain_mutation(directory, &["stash", "drop", "--quiet", &stash.name()])?;
        // Git addresses a drop by position. Another process can still change the list during this command.
        if self.stash_id_list(directory)? != expected {
            anyhow::bail!("The stash list changed during deletion. Check the remaining entries before continuing.");
        }
        Ok(true)
    }

    /// The commit ids of the stash list, newest first (`git stash list --format=%H`).
    fn stash_id_list(&self, directory: &Path) -> Result<Vec<String>> {
        let list = self.run(directory, &["stash", "list", "--format=%H"])?;
        list.ensure_success(&[])?;
        Ok(lines(&list.output).into_iter().map(str::to_string).collect())
    }

    /// The files of `stash`: its tracked changes (`stash^1` to `stash`, with renames) followed by its untracked files
    /// (the tree of `stash^3`, as Added). Read the same way History reads a commit's files (C#: `StashChangesAsync`), but
    /// with the submodules that a setting hides: `git stash show` leaves them out, and a stash that holds nothing else
    /// would look empty.
    pub fn stash_changes(&self, location: &RepositoryLocation, stash: &StashEntry) -> Result<Vec<StashFile>> {
        ensure_object_id(&stash.id)?;
        let (tracked, submodules) =
            self.commit_files_listed(location, &stash.id, Some(stash.base_id()), Hidden::Listed)?;
        let names = |file: &CommitFile, paths: &HashSet<Vec<u8>>| {
            let is_named = |name: &str| paths.iter().any(|path| String::from_utf8_lossy(path) == name);
            is_named(&file.path) || file.old_path.as_deref().is_some_and(is_named)
        };
        let mut files: Vec<StashFile> = tracked
            .into_iter()
            .map(|file| StashFile {
                is_submodule: names(&file, &submodules.changed),
                hidden_by_git: names(&file, &submodules.hidden),
                path: file.path,
                old_path: file.old_path,
                code: file.code,
                is_untracked: false,
            })
            .collect();
        if let Some(untracked) = stash.untracked_id() {
            let added = self.commit_files(location, untracked, None)?;
            files.extend(added.into_iter().map(|file| StashFile {
                path: file.path,
                old_path: None,
                code: 'A',
                is_untracked: true,
                is_submodule: false,
                hidden_by_git: false,
            }));
        }
        Ok(files)
    }

    /// The comparison of one file of a stash, as History compares a commit with a chosen parent: a tracked change is the
    /// stash commit against its base commit, an untracked file the untracked-files commit against nothing (Added).
    pub fn stash_diff_request(location: &RepositoryLocation, stash: &StashEntry, file: &StashFile) -> DiffRequest {
        let directory = location.command_directory().clone();
        if file.is_untracked {
            DiffRequest {
                directory,
                path: file.path.clone(),
                old_path: None,
                kind: DiffKind::Commit,
                commit: stash.untracked_id().map(String::from),
                parent: None,
                ignore_whitespace: false,
                full_context: false,
            }
        } else {
            DiffRequest {
                directory,
                path: file.path.clone(),
                old_path: file.old_path.clone(),
                kind: DiffKind::Commit,
                commit: Some(stash.id.clone()),
                parent: Some(stash.base_id().to_string()),
                ignore_whitespace: false,
                full_context: false,
            }
        }
    }

    // ------------------------------------------------------------------ helpers

    fn verify_stash(&self, directory: &Path, stash: &StashEntry) -> Result<()> {
        match self.stash_at(directory, stash.index)? {
            Some(id) if id.eq_ignore_ascii_case(&stash.id) => Ok(()),
            _ => Err(git_error(STASH_LIST_CHANGED, 1)),
        }
    }

    /// The commit of `stash@{n}`, or None when there is no such entry.
    fn stash_at(&self, directory: &Path, index: usize) -> Result<Option<String>> {
        let spec = format!("refs/stash@{{{index}}}^{{commit}}");
        let result = self.run(directory, &["rev-parse", "--verify", "--quiet", &spec])?;
        result.ensure_success(&[1, 128])?;
        Ok((result.exit_code == 0).then(|| result.output.trim().to_string()))
    }

    fn stash_tip(&self, directory: &Path) -> Result<Option<String>> {
        let result = self.run(directory, &["rev-parse", "--verify", "--quiet", "refs/stash^{commit}"])?;
        result.ensure_success(&[1, 128])?;
        Ok((result.exit_code == 0).then(|| result.output.trim().to_string()))
    }

    /// The stash's index commit differs from its base: it holds staged changes.
    fn has_staged_changes(&self, directory: &Path, stash: &StashEntry) -> Result<bool> {
        if stash.parents.len() < 2 {
            return Ok(false);
        }
        let base = format!("{}^{{tree}}", stash.base_id());
        let index = format!("{}^{{tree}}", stash.parents[1]);
        let result = self.run(directory, &["rev-parse", &base, &index])?;
        result.ensure_success(&[])?;
        let trees = lines(&result.output);
        Ok(trees.len() == 2 && trees[0] != trees[1])
    }

    /// Paths with unmerged index entries (`git ls-files --unmerged`), each once.
    pub(crate) fn unmerged_paths(&self, directory: &Path) -> Result<Vec<String>> {
        let result = self.run(directory, &["ls-files", "--unmerged", "-z"])?;
        result.ensure_success(&[])?;
        let mut paths: Vec<String> = Vec::new();
        for entry in result.output.split('\0').filter(|entry| !entry.is_empty()) {
            if let Some(tab) = entry.find('\t')
                && !entry[tab + 1..].is_empty()
                && !paths.iter().any(|path| path == &entry[tab + 1..])
            {
                paths.push(entry[tab + 1..].to_string());
            }
        }
        Ok(paths)
    }
}

/// A write: options for `run_with`.
fn writes() -> crate::process::RunOptions {
    crate::process::RunOptions { write: true, ..Default::default() }
}

/// Git refused `--index` because the staged changes do not apply to the current index.
fn is_index_conflict(result: &GitResult) -> bool {
    let text = format!("{}\n{}", result.error, result.output).to_ascii_lowercase();
    text.contains("conflicts in index") || text.contains("try without --index")
}

/// Splits Git's stash subject: "On <branch>: <message>" (a message was given), "WIP on <branch>: <commit> <subject>"
/// (none was). A detached HEAD reads "(no branch)". Branch names cannot contain ':'. Returns (branch, message, work in
/// progress). C#: `ParseStashSubject`.
pub(crate) fn parse_stash_subject(subject: &str) -> (Option<String>, String, bool) {
    for (prefix, automatic) in [("WIP on ", true), ("On ", false)] {
        let Some(rest) = subject.strip_prefix(prefix) else { continue };
        let Some(colon) = rest.find(": ") else { break };
        let branch = &rest[..colon];
        return (
            if branch == "(no branch)" || branch.is_empty() { None } else { Some(branch.to_string()) },
            rest[colon + 2..].to_string(),
            automatic,
        );
    }
    (None, subject.to_string(), false)
}

/// Adds one entry as `STASH_FORMAT` prints it.
fn add_stash(output: &mut String, commit: &git2::Commit, subject: &str) {
    if !output.is_empty() {
        output.push('\0');
    }
    let parents: Vec<String> = commit.parent_ids().map(|parent| parent.to_string()).collect();
    let (id, time) = (commit.id(), commit.committer().when().seconds());
    output.push_str(&format!("{id}\0{subject}\0{time}\0{}", parents.join(" ")));
}

/// C#: `ParseStashList` over `%H%x00%gs%x00%ct%x00%P` records.
pub(crate) fn parse_stash_list(output: &str) -> Vec<StashEntry> {
    // -z ends every entry with NUL, and the format separates its four fields with NUL.
    let fields: Vec<&str> = output.split('\0').collect();
    let mut stashes = Vec::new();
    let mut index = 0;
    while index + 3 < fields.len() {
        let id = fields[index].trim_matches(['\n', '\r']);
        if id.is_empty() {
            break;
        }
        let subject = fields[index + 1];
        let created = fields[index + 2].trim().parse::<i64>().unwrap_or(i64::MIN);
        let parents: Vec<String> = fields[index + 3].split(' ').filter(|p| !p.is_empty()).map(String::from).collect();
        index += 4;
        if parents.len() < 2 {
            continue; // not a stash commit (Git's reflog may hold anything a script stored)
        }
        let (branch, message, automatic) = parse_stash_subject(subject);
        stashes.push(StashEntry {
            index: stashes.len(),
            id: id.to_string(),
            subject: subject.to_string(),
            message,
            branch,
            is_work_in_progress: automatic,
            created,
            parents,
        });
    }
    stashes
}

fn remaining_stashes(mut ids: Vec<String>, index: usize, selected: &str) -> Option<Vec<String>> {
    if !ids.get(index)?.eq_ignore_ascii_case(selected) {
        return None;
    }
    ids.remove(index);
    Some(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_snapshot_before_drop_must_still_contain_the_selected_commit_at_that_position() {
        let ids = vec![String::from("new"), String::from("selected"), String::from("old")];
        assert_eq!(remaining_stashes(ids.clone(), 0, "selected"), None);
        assert_eq!(remaining_stashes(ids.clone(), 3, "selected"), None);
        assert_eq!(remaining_stashes(ids, 1, "selected").unwrap(), ["new", "old"]);
    }

    #[test]
    fn stash_subjects_are_split() {
        assert_eq!(parse_stash_subject("On main: fix the thing"), (Some("main".into()), "fix the thing".into(), false));
        assert_eq!(
            parse_stash_subject("WIP on feature/x: 1a2b3c4 subject: more"),
            (Some("feature/x".into()), "1a2b3c4 subject: more".into(), true)
        );
        assert_eq!(parse_stash_subject("WIP on (no branch): 1a2b3c4 s"), (None, "1a2b3c4 s".into(), true));
        assert_eq!(parse_stash_subject("something else"), (None, "something else".into(), false));
        assert_eq!(parse_stash_subject("On main"), (None, "On main".into(), false));
    }

    // C#: StashTests.Stash_subjects_name_the_branch_and_the_message (the theory's six cases).
    #[test]
    fn stash_subjects_name_the_branch_and_the_message() {
        let cases: [(&str, Option<&str>, &str, bool); 6] = [
            ("On main: Fix the login form", Some("main"), "Fix the login form", false),
            ("WIP on feature/x: 1a2b3c4 Add the table", Some("feature/x"), "1a2b3c4 Add the table", true),
            ("On (no branch): Try the parser", None, "Try the parser", false),
            ("WIP on (no branch): 1a2b3c4 Base", None, "1a2b3c4 Base", true),
            ("On main: Note: with a colon", Some("main"), "Note: with a colon", false),
            ("stored by a script", None, "stored by a script", false),
        ];
        for (subject, branch, message, automatic) in cases {
            assert_eq!(
                parse_stash_subject(subject),
                (branch.map(String::from), message.to_string(), automatic),
                "{subject}"
            );
        }
    }

    #[test]
    fn a_stash_list_is_parsed_and_foreign_entries_are_skipped() {
        let id = |c: char| c.to_string().repeat(40);
        let output = format!(
            "{}\0On main: one\0 1700000000\0{} {}\0{}\0WIP on main: abc s\0xyz\0{} {} {}\0{}\0not a stash\0 1\0{}\0",
            id('a'),
            id('1'),
            id('2'),
            id('b'),
            id('3'),
            id('4'),
            id('5'),
            id('c'),
            id('6')
        );
        let stashes = parse_stash_list(&output);
        assert_eq!(stashes.len(), 2);
        assert_eq!(stashes[0].index, 0);
        assert_eq!(stashes[0].created, 1_700_000_000);
        assert_eq!(stashes[0].name(), "stash@{0}");
        assert_eq!(stashes[0].untracked_id(), None);
        assert_eq!(stashes[1].index, 1);
        assert_eq!(stashes[1].created, i64::MIN);
        assert!(stashes[1].is_work_in_progress);
        assert_eq!(stashes[1].untracked_id(), Some(id('5').as_str()));
        assert_eq!(stashes[1].base_id(), id('3'));
    }
}
