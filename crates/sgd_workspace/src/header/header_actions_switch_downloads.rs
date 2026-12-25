//! A switch that first needs large files (Git LFS) from a server: they come before anything changes, with Cancel on the
//! row and the sign-in dialogs; and after a switch that then failed, the stashed changes come back.

use sgd_core::{Cancel, Git, RepositoryLocation, RepositoryStatus};

use super::header_actions::HeaderActions;
use crate::operations::OperationHandle;
use crate::threading::Clock;

/// What the status row says when the person ended a switch before it changed anything.
const CANCELLED_UNCHANGED: &str = "Switch cancelled. Nothing was changed.";

/// The same when the changes had been stashed and are back.
pub(super) const CANCELLED_AND_BACK: &str = "Switch cancelled. Your changes are back.";

impl HeaderActions {
    /// Downloads what a switch to `target` needs, before it changes anything: a download that fails, is cancelled or is
    /// refused a sign-in then leaves the checkout as it was, and nothing has to come out of a stash.
    pub(super) fn bring_large_files(
        clock: &dyn Clock,
        git: &Git,
        location: &RepositoryLocation,
        target: &str,
        handle: &OperationHandle,
    ) -> anyhow::Result<()> {
        let brought = Self::with_progress(
            clock,
            handle.clone(),
            &format!("Switching to {target}"),
            false,
            false,
            |progress, cancel| git.bring_large_files_for_switch(location, target, Some(progress), cancel),
        );
        // said only if the person cancels, here or in the dialog that a question of this attempt opens
        if brought.is_err() {
            handle.say_when_cancelled(CANCELLED_UNCHANGED);
        }
        brought.map(drop)
    }

    /// Puts the changes of the stash `id` back after a switch that failed. Only where the switch changed nothing: `clean`
    /// is the checkout as the stash left it. False: the changes are still in the stash.
    pub(super) fn bring_changes_back(
        git: &Git,
        location: &RepositoryLocation,
        id: &str,
        clean: &RepositoryStatus,
    ) -> bool {
        let Ok(now) = git.status(location) else { return false };
        if now.head != clean.head || now.branch != clean.branch || now.changes != clean.changes {
            return false;
        }
        let Some(entry) = git.stashes(location).ok().and_then(|all| all.into_iter().find(|stash| stash.id == id))
        else {
            return false;
        };
        // dropped: applied without a conflict, so nothing of it is left only in the stash
        matches!(git.apply_stash(location, &entry, true, &Cancel::new()), Ok(applied) if applied.dropped)
    }
}
