//! Resolving a conflicted path with one side's version, through Git (the index is only written by Git). Port of
//! `GitRepository.Conflicts.cs`.

use crate::Git;
use crate::cancel::Cancel;
use crate::model::{ConflictSide, RepositoryLocation};
use crate::repository::require_worktree;
use crate::write_guard::WriteKind;
use anyhow::Result;

impl Git {
    /// Resolves `path` with one side's version and stages it: `git checkout --ours|--theirs -- path` then
    /// `git add -A -- path`. When that side deleted the file (it has no stage 2 or 3), the resolution is the deletion:
    /// the working file is removed and the removal staged. C#: `TakeConflictSideAsync`. `cancel` ends it until the file is
    /// about to change.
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
            require_worktree(location)?;
            crate::native_conflict_side::take(self, location, path, side, cancel, round)
        })
    }
}
