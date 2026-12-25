//! A switch that first needs large files (Git LFS) from a server: they come before anything changes, with Cancel on the
//! row and the sign-in dialogs; and after a switch that then failed, the stashed changes come back.

use sgd_core::{Cancel, Git, Progress, RepositoryLocation, RepositoryStatus};

use super::header_actions::HeaderActions;
use crate::operations::{GitOperationProgress, OperationHandle};
use crate::threading::Clock;

/// What the status row says when the person ended a switch before it changed anything.
const CANCELLED_UNCHANGED: &str = "Switch cancelled. Nothing was changed.";

/// The same when the changes had been stashed and are back.
pub(super) const CANCELLED_AND_BACK: &str = "Switch cancelled. Your changes are back.";

impl HeaderActions {
    /// Downloads what a switch to `target` needs, before it changes anything: a download that fails, is cancelled or is
    /// refused a sign-in then leaves the checkout as it was, and nothing has to come out of a stash. `before_stash`: so does
    /// a switch that could not go either once the changes are stashed.
    pub(super) fn bring_large_files(
        clock: &dyn Clock,
        git: &Git,
        location: &RepositoryLocation,
        target: &str,
        before_stash: bool,
        handle: &OperationHandle,
    ) -> anyhow::Result<()> {
        let brought = Self::with_progress(
            clock,
            handle.clone(),
            &format!("Switching to {target}"),
            false,
            false,
            |progress, cancel| match before_stash {
                true => git.check_switch_before_stash(location, target, Some(progress), cancel),
                false => git.bring_large_files_for_switch(location, target, Some(progress), cancel),
            },
        );
        // said only if the person cancels, here or in the dialog that a question of this attempt opens
        if brought.is_err() {
            handle.say_when_cancelled(CANCELLED_UNCHANGED);
        }
        brought.map(drop)
    }

    /// Puts the changes of the stash `id` back after a switch or a pick that failed. Only where that changed nothing:
    /// `clean` is the checkout as the stash left it. Large files that the changes need are downloaded with progress and
    /// a Cancel of their own, never the operation's, which may be what ended it. False: the changes are still in the
    /// stash.
    pub(crate) fn bring_changes_back(
        clock: &dyn Clock,
        handle: &OperationHandle,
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
        let own = Cancel::new();
        let progress =
            GitOperationProgress::new(clock, handle.clone(), "Bringing your changes back", false, false, None);
        // until the way back is over
        let step = std::cell::OnceCell::new();
        let offer = || {
            step.get_or_init(|| handle.offer_cancel_of(own.clone()));
        };
        let report = |value: Progress| {
            if value.phase == Progress::LARGE_FILES {
                offer();
            }
            progress.report(value);
        };
        // dropped: applied without a conflict, so nothing of it is left only in the stash
        matches!(git.apply_stash_with_progress(location, &entry, true, Some(&report), &own), Ok(applied) if applied.dropped)
    }
}
