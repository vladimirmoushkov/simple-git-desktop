//! Which writes may run in a repository with SHA-256 object names. [`PROVEN_WITH_SHA256`] is the one place that decides:
//! a write that is not in it is refused by name, before it waits for the lock and before it changes anything.
//!
//! Every write to an existing repository goes through `Git::in_write_lock` and has to say which [`WriteKind`] it is, so a new
//! one cannot be left out. `tests/sha256_write_guard.rs` calls each of them in a SHA-256 repository. Other repositories
//! met under that lock (a submodule, the target of a push) are opened by [`crate::other_repository::open`], which has a
//! check of its own; a new repository is SHA-1, and libgit2 refuses to fetch from one format into the other.

use crate::Git;
use crate::model::RepositoryLocation;
use crate::object_id::Format;
use crate::process::unsupported_error;
use anyhow::Result;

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

/// The writes a twin test has shown to leave a SHA-256 repository as Git 2.56 leaves it. None yet.
const PROVEN_WITH_SHA256: &[WriteKind] = &[];

/// What the app says at a command that [`Git::write_blocked`] disables. The one place with these words.
pub const READ_ONLY: &str = "This repository uses SHA-256 object names. Simple Git Desktop can only read it for now.";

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

    fn may_run(self, ids: Format) -> bool {
        ids == Format::Sha1 || PROVEN_WITH_SHA256.contains(&self)
    }

    /// Whether the built-in engine may do this in a repository of the format.
    fn check(self, ids: Format) -> Result<()> {
        if self.may_run(ids) {
            return Ok(());
        }
        Err(unsupported_error(
            self.name(),
            "this repository uses SHA-256 object names, which the built-in engine does not write yet; nothing was changed",
        ))
    }
}

impl Git {
    /// Why the app offers no `write` in the repository at `location`, or None. For the state of a button, so it reads no
    /// file: it answers from the format `Git::open` found, and None when that is not known. The write itself is
    /// checked again when it runs.
    pub fn write_blocked(&self, location: &RepositoryLocation, write: WriteKind) -> Option<&'static str> {
        let ids = self.known_format(&location.git_directory).filter(|_| self.is_native())?;
        (!write.may_run(ids)).then_some(READ_ONLY)
    }

    /// The check before the wait for the write lock, by the format `Git::open` found.
    pub(crate) fn check_write(&self, location: &RepositoryLocation, write: WriteKind) -> Result<()> {
        if self.is_native() { write.check(self.format_for(location)?) } else { Ok(()) }
    }

    /// The check that counts, once the lock is held: another repository can be in the folder by now, so the
    /// configuration is read again.
    pub(crate) fn check_write_again(&self, location: &RepositoryLocation, write: WriteKind) -> Result<()> {
        if !self.is_native() {
            return Ok(());
        }
        self.forget_format(&location.git_directory);
        write.check(self.format_for(location)?)
    }
}
