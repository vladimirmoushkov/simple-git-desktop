//! Which writes may run in a repository with SHA-256 object names, and in one that keeps its references in a reftable.
//! [`PROVEN_WITH_SHA256`] and [`PROVEN_WITH_REFTABLE`] are the one place that decides: a write that is not in the list is
//! refused by name, before it waits for the lock and before it changes anything.
//!
//! Every write to an existing repository goes through `Git::in_write_lock` and has to say which [`WriteKind`] it is, so a new
//! one cannot be left out. `tests/sha256_write_guard.rs` calls each of them in both. Other repositories
//! met under that lock (a submodule, the target of a push) are opened by [`crate::other_repository::open`], which has a
//! check of its own; a new repository is SHA-1, and libgit2 refuses to fetch from one format into the other.
//!
//! The same for objects that Git reads in the place of the recorded ones: libgit2 follows no `git replace`, so a merge, a
//! switch or an undo would work with other trees and parents than Git and report success. [`PROVEN_WITH_REPLACED`] lists the
//! writes that read no object that matters. `info/grafts` gives commits other parents only, and libgit2 does follow it:
//! [`PROVEN_WITH_GRAFTS`] is longer.

use crate::Git;
use crate::model::RepositoryLocation;
use crate::object_id::Format;
use crate::process::unsupported_error;
use crate::state::Formats;
use anyhow::Result;
use std::path::Path;

/// A write to an existing repository, as the person asked for it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WriteKind {
    Stage,
    Unstage,
    StageLines,
    TakeConflictSide,
    Commit,
    UndoCommit,
    Squash,
    Switch,
    CreateBranch,
    DeleteBranch,
    Merge,
    CherryPick,
    ContinueCherryPick,
    SkipCherryPick,
    AbortCherryPick,
    AbortMerge,
    Stash,
    ApplyStash,
    DropStash,
    AddWorktree,
    MoveWorktree,
    LockWorktree,
    UnlockWorktree,
    RemoveWorktree,
    Fetch,
    Pull,
    Push,
    RewriteRemote,
    SaveRemote,
    InitializeSubmodules,
    CheckOutRecordedSubmodules,
    CheckOutLatestSubmodule,
    SyncSubmoduleUrl,
    AddSubmodule,
    RemoveSubmodule,
    ApplySpeedUp,
    RemoveSpeedUp,
    TurnOffGitSpeedUps,
}

/// The writes a twin test has shown to leave a SHA-256 repository as Git 2.56 leaves it
/// (`tests/native_sha256_writes.rs`).
const PROVEN_WITH_SHA256: &[WriteKind] = &[WriteKind::Stage, WriteKind::Unstage, WriteKind::Commit];

/// The writes a twin test has shown to leave a repository with a reftable as Git 2.56 leaves it. None yet.
const PROVEN_WITH_REFTABLE: &[WriteKind] = &[];

/// The writes that leave a repository with replaced objects as Git 2.56 leaves it, whichever object is replaced: they read
/// none, or none whose replacement could change the result (`tests/sha256_write_guard.rs`). Staging is not here: with
/// `core.autocrlf` it looks at the line ends of the staged file, which can be replaced. Nor is deleting a branch, which asks
/// whether it is merged.
const PROVEN_WITH_REPLACED: &[WriteKind] = &[
    WriteKind::CreateBranch,
    WriteKind::MoveWorktree,
    WriteKind::LockWorktree,
    WriteKind::UnlockWorktree,
    WriteKind::SaveRemote,
    WriteKind::SyncSubmoduleUrl,
    WriteKind::TurnOffGitSpeedUps,
];

/// The writes that leave a repository with grafted commits as Git leaves it, or refuse by name what they do not do there
/// (`tests/sha256_write_guard.rs`). Dropping a stash is not here: Git refuses one whose commit was grafted. Setting up a
/// submodule again after `git submodule deinit` is not here, because it left the folder empty when this was compared.
const PROVEN_WITH_GRAFTS: &[WriteKind] = &[
    WriteKind::Stage,
    WriteKind::Unstage,
    WriteKind::StageLines,
    WriteKind::TakeConflictSide,
    WriteKind::Commit,
    WriteKind::UndoCommit,
    WriteKind::Squash,
    WriteKind::Switch,
    WriteKind::CreateBranch,
    WriteKind::DeleteBranch,
    WriteKind::Merge,
    WriteKind::CherryPick,
    WriteKind::ContinueCherryPick,
    WriteKind::SkipCherryPick,
    WriteKind::AbortCherryPick,
    WriteKind::AbortMerge,
    WriteKind::Stash,
    WriteKind::ApplyStash,
    WriteKind::AddWorktree,
    WriteKind::MoveWorktree,
    WriteKind::LockWorktree,
    WriteKind::UnlockWorktree,
    WriteKind::RemoveWorktree,
    WriteKind::Fetch,
    WriteKind::Pull,
    WriteKind::Push,
    WriteKind::RewriteRemote,
    WriteKind::SaveRemote,
    WriteKind::CheckOutRecordedSubmodules,
    WriteKind::CheckOutLatestSubmodule,
    WriteKind::SyncSubmoduleUrl,
    WriteKind::AddSubmodule,
    WriteKind::RemoveSubmodule,
    WriteKind::TurnOffGitSpeedUps,
];

/// What Git reads in the place of recorded objects.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Substituted {
    /// `git replace` left something, or it cannot be told.
    pub replaced: bool,
    /// `info/grafts` has something, or it cannot be told.
    pub grafts: bool,
}

impl Substituted {
    fn look(common: &Path) -> Substituted {
        let grafts = match std::fs::metadata(common.join("info").join("grafts")) {
            Ok(file) => !file.is_file() || file.len() > 0,
            Err(error) => error.kind() != std::io::ErrorKind::NotFound,
        };
        Substituted { replaced: crate::ref_store::has_replaced(common).unwrap_or(true), grafts }
    }
}

/// Refuses to work in another repository than the one the write is for (a submodule) when it has replaced objects; `what`
/// names it.
pub(crate) fn refuse_replaced(common: &Path, operation: &str, what: &str) -> Result<()> {
    if Substituted::look(common).replaced {
        return Err(unsupported_error(
            operation,
            format!("{what} has replaced objects (git replace), which the built-in engine does not follow yet"),
        ));
    }
    Ok(())
}

/// What the app says at a command that [`Git::write_blocked`] disables. These are the one place with these words.
pub const NOT_YET_WITH_SHA256: &str = "Simple Git Desktop can't do this in a repository with SHA-256 object names yet.";
/// As [`NOT_YET_WITH_SHA256`], for references in a reftable.
pub const READ_ONLY_REFTABLE: &str =
    "This repository keeps its references in the reftable format. Simple Git Desktop can only read it for now.";
/// As [`NOT_YET_WITH_SHA256`], for objects that `git replace` replaced.
pub const NOT_YET_WITH_REPLACED: &str =
    "Simple Git Desktop can't do this in a repository with replaced objects (git replace) yet.";
/// As [`NOT_YET_WITH_SHA256`], for commits with other parents in `info/grafts`.
pub const NOT_YET_WITH_GRAFTS: &str =
    "Simple Git Desktop can't do this in a repository with grafted commits (info/grafts) yet.";

impl WriteKind {
    /// In the words of the refusal: "can't ... yet".
    fn name(self) -> &'static str {
        match self {
            WriteKind::Stage => "stage files",
            WriteKind::Unstage => "unstage files",
            WriteKind::StageLines => "stage or unstage lines",
            WriteKind::TakeConflictSide => "take one side of a conflict",
            WriteKind::Commit => "commit",
            WriteKind::UndoCommit => "undo a commit",
            WriteKind::Squash => "squash commits",
            WriteKind::Switch => "switch branches",
            WriteKind::CreateBranch => "create a branch",
            WriteKind::DeleteBranch => "delete a branch",
            WriteKind::Merge => "merge a branch",
            WriteKind::CherryPick => "cherry-pick",
            WriteKind::ContinueCherryPick => "continue a cherry-pick",
            WriteKind::SkipCherryPick => "skip a commit of a cherry-pick",
            WriteKind::AbortCherryPick => "abort a cherry-pick",
            WriteKind::AbortMerge => "abort a merge",
            WriteKind::Stash => "create a stash",
            WriteKind::ApplyStash => "apply a stash",
            WriteKind::DropStash => "drop a stash",
            WriteKind::AddWorktree => "add a worktree",
            WriteKind::MoveWorktree => "move a worktree",
            WriteKind::LockWorktree => "lock a worktree",
            WriteKind::UnlockWorktree => "unlock a worktree",
            WriteKind::RemoveWorktree => "remove a worktree",
            WriteKind::Fetch => "fetch",
            WriteKind::Pull => "pull",
            WriteKind::Push => "push",
            WriteKind::RewriteRemote => "rewrite the remote branch",
            WriteKind::SaveRemote => "save a remote",
            WriteKind::InitializeSubmodules => "initialize submodules",
            WriteKind::CheckOutRecordedSubmodules => "check out the recorded commits of submodules",
            WriteKind::CheckOutLatestSubmodule => "check out the latest commit of a submodule",
            WriteKind::SyncSubmoduleUrl => "sync the address of a submodule",
            WriteKind::AddSubmodule => "add a submodule",
            WriteKind::RemoveSubmodule => "remove a submodule",
            WriteKind::ApplySpeedUp => "speed up Git",
            WriteKind::RemoveSpeedUp => "undo the speed-up of Git",
            WriteKind::TurnOffGitSpeedUps => "turn off Git's speed-ups",
        }
    }

    /// What the repository has that this write is not proven for.
    fn missing(self, kept: Formats, substituted: Substituted) -> Option<Unproven> {
        if kept.ids != Format::Sha1 && !PROVEN_WITH_SHA256.contains(&self) {
            Some(Unproven::Sha256)
        } else if kept.tables && !PROVEN_WITH_REFTABLE.contains(&self) {
            Some(Unproven::Reftable)
        } else if substituted.replaced && !PROVEN_WITH_REPLACED.contains(&self) {
            Some(Unproven::Replaced)
        } else if substituted.grafts && !PROVEN_WITH_GRAFTS.contains(&self) {
            Some(Unproven::Grafts)
        } else {
            None
        }
    }

    /// Whether the built-in engine may do this in a repository of the formats and with what is read in place of its objects.
    fn check(self, kept: Formats, substituted: Substituted) -> Result<()> {
        let what = match self.missing(kept, substituted) {
            None => return Ok(()),
            Some(Unproven::Sha256) => "uses SHA-256 object names, with which the built-in engine does not do this yet",
            Some(Unproven::Reftable) => {
                "keeps its references in a reftable (extensions.refStorage), which the built-in engine does not write yet"
            }
            Some(Unproven::Replaced) => {
                "has replaced objects (git replace), which the built-in engine does not follow here yet"
            }
            Some(Unproven::Grafts) => {
                "has grafted commits (info/grafts), which the built-in engine does not follow here yet"
            }
        };
        Err(unsupported_error(self.name(), format!("this repository {what}; nothing was changed")))
    }
}

#[derive(Clone, Copy)]
enum Unproven {
    Sha256,
    Reftable,
    Replaced,
    Grafts,
}

impl Git {
    /// Why the app offers no `write` in the repository at `location`, or None. For the state of a button, so it reads no
    /// file: it answers from what `Git::open` and the last status found, and None when that is not known. The
    /// write itself is checked again when it runs.
    pub fn write_blocked(&self, location: &RepositoryLocation, write: WriteKind) -> Option<&'static str> {
        let kept = self.known_formats(&location.git_directory).filter(|_| self.is_native())?;
        let substituted = self.inner.state.substituted.lock().unwrap().get(&location.common_directory).copied();
        Some(match write.missing(kept, substituted.unwrap_or_default())? {
            Unproven::Sha256 => NOT_YET_WITH_SHA256,
            Unproven::Reftable => READ_ONLY_REFTABLE,
            Unproven::Replaced => NOT_YET_WITH_REPLACED,
            Unproven::Grafts => NOT_YET_WITH_GRAFTS,
        })
    }

    /// The check before the wait for the write lock, by the format `Git::open` found and what is read in place of
    /// recorded objects now.
    pub(crate) fn check_write(&self, location: &RepositoryLocation, write: WriteKind) -> Result<()> {
        if !self.is_native() {
            return Ok(());
        }
        write.check(self.formats_for(location)?, self.look_for_substituted(&location.common_directory))
    }

    /// What is read in place of the objects of the repository with this common folder. It is kept for
    /// [`Git::write_blocked`] only: a write looks again.
    pub(crate) fn look_for_substituted(&self, common: &Path) -> Substituted {
        let found = Substituted::look(common);
        let mut kept = self.inner.state.substituted.lock().unwrap();
        if kept.len() >= 256 {
            kept.clear();
        }
        kept.insert(common.to_path_buf(), found);
        found
    }

    /// The check that counts, once the lock is held: another repository can be in the folder by now, or an object can have
    /// been replaced, so everything is read again.
    pub(crate) fn check_write_again(&self, location: &RepositoryLocation, write: WriteKind) -> Result<()> {
        if !self.is_native() {
            return Ok(());
        }
        self.forget_format(&location.git_directory);
        write.check(self.formats_for(location)?, self.look_for_substituted(&location.common_directory))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Cancel;

    /// An object that is replaced while a write waits for another one is found under the lock.
    #[test]
    fn what_is_replaced_during_the_wait_counts() {
        let folder = std::env::temp_dir().join(format!("sgd-replaced-wait-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let repo = git2::Repository::init(&folder).unwrap();
        let git = Git::native([]);
        // (by hand: `Git::open` sets libgit2 up for one configuration in the whole process)
        let location = RepositoryLocation {
            common_directory: repo.path().to_path_buf(),
            git_directory: repo.path().to_path_buf(),
            worktree_path: Some(folder.clone()),
            is_bare: false,
        };
        std::thread::scope(|scope| {
            let holder = "the first write";
            let first = scope.spawn(|| {
                git.in_write_lock(&location, WriteKind::Commit, &Cancel::new(), Some(holder), || {
                    while git.writes_waiting_behind(&location, holder) == 0 {
                        std::thread::yield_now();
                    }
                    let names = location.common_directory.join("refs").join("replace");
                    std::fs::create_dir_all(&names).unwrap();
                    std::fs::write(names.join("0".repeat(40)), "0").unwrap();
                    Ok(())
                })
            });
            while !git.write_in_progress(&location) && !first.is_finished() {
                std::thread::yield_now();
            }
            let second = git.in_write_lock(&location, WriteKind::Commit, &Cancel::new(), None, || Ok(()));
            let said = format!("{:#}", second.unwrap_err());
            assert!(said.contains("git replace"), "{said}");
            first.join().unwrap().unwrap();
        });
        assert_eq!(git.write_blocked(&location, WriteKind::Commit), Some(NOT_YET_WITH_REPLACED));
        assert_eq!(git.write_blocked(&location, WriteKind::LockWorktree), None);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
