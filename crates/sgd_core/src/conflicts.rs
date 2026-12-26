//! Resolving a conflicted path with one side's version, through Git (the index is only written by Git). Port of
//! `GitRepository.Conflicts.cs`.

use crate::Git;
use crate::cancel::Cancel;
use crate::model::{ConflictSide, RepositoryLocation};
use crate::process::{RunOptions, git_error};
use crate::repository::require_worktree;
use crate::write_guard::WriteKind;
use anyhow::Result;
use std::collections::HashSet;

impl Git {
    /// Resolves `path` with one side's version and stages it: `git checkout --ours|--theirs -- path` then
    /// `git add -A -- path`. When that side deleted the file (it has no stage 2 or 3), the resolution is the deletion:
    /// the working file is removed and the removal staged. C#: `TakeConflictSideAsync`; `cancel` applies only while
    /// waiting for another write to the repository.
    pub fn take_conflict_side(
        &self,
        location: &RepositoryLocation,
        path: &str,
        side: ConflictSide,
        cancel: &Cancel,
    ) -> Result<()> {
        self.take_conflict_side_noticing(location, path, side, cancel).map(|_| ())
    }

    /// [`Git::take_conflict_side`], with the sentences for the person: a Git LFS file whose content is not downloaded.
    pub fn take_conflict_side_noticing(
        &self,
        location: &RepositoryLocation,
        path: &str,
        side: ConflictSide,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        self.take_conflict_side_with_progress(location, path, side, None, cancel)
    }

    /// The same, and `progress` hears how far the download of a large file is.
    pub fn take_conflict_side_with_progress(
        &self,
        location: &RepositoryLocation,
        path: &str,
        side: ConflictSide,
        progress: Option<&dyn Fn(crate::progress::Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        if path.is_empty() {
            anyhow::bail!("A path is required.");
        }
        self.in_write_lock_with_large_files(location, WriteKind::TakeConflictSide, cancel, progress, |round| {
            let directory = require_worktree(location)?;
            if self.is_native() {
                return crate::native_conflict_side::take(self, location, path, side, cancel, round);
            }
            let args: Vec<String> =
                ["ls-files", "--unmerged", "-z", "--", path].iter().map(|s| s.to_string()).collect();
            let unmerged =
                self.run_with(&directory, &args, &RunOptions { literal_paths: true, ..Default::default() })?;
            unmerged.ensure_success(&[])?;
            // "<mode> <object> <stage>\t<path>": the stages this path has.
            let stages: HashSet<&str> = unmerged
                .output
                .split('\0')
                .filter(|entry| !entry.is_empty())
                .filter(|entry| &entry[entry.find('\t').map_or(0, |tab| tab + 1)..] == path)
                .filter_map(|entry| entry.split('\t').next()?.split(' ').next_back())
                .collect();
            if stages.is_empty() {
                return Err(git_error(format!("{path} has no conflict to resolve."), -1));
            }
            let wanted = if side == ConflictSide::Ours { "2" } else { "3" };
            if stages.contains(wanted) {
                let option = if side == ConflictSide::Ours { "--ours" } else { "--theirs" };
                let checkout: Vec<String> = ["checkout", option, "--", path].iter().map(|s| s.to_string()).collect();
                self.run_mutation(&directory, &checkout, true, None)?;
            } else {
                // Resolve the containing directory, leaving a final symlink as the entry to remove.
                let full = directory.join(path);
                match std::fs::symlink_metadata(&full) {
                    Ok(meta) if meta.is_file() || meta.is_symlink() => {
                        let parent = full.parent().ok_or_else(|| git_error("Invalid conflict path.", -1))?;
                        let parent = parent.canonicalize()?;
                        if !parent.starts_with(directory.canonicalize()?) {
                            return Err(git_error("The conflict is outside this checkout.", -1));
                        }
                        let name = full.file_name().ok_or_else(|| git_error("Invalid conflict path.", -1))?;
                        std::fs::remove_file(parent.join(name))?;
                    }
                    Ok(_) => {}
                    Err(error) if crate::not_there::is_missing(&error) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            let add: Vec<String> = ["add", "-A", "--", path].iter().map(|s| s.to_string()).collect();
            self.run_mutation(&directory, &add, true, None)?;
            Ok(Vec::new())
        })
    }
}
