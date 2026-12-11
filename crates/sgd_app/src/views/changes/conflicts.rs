//! Conflicts in the Changes tab: the tools under the lists while the selected file has a conflict, and the note that
//! says what Continue commits during a cherry-pick.
//!
//! TODO(port): `Views/Sidebar.axaml` (`ConflictTools`: Use ours, Use theirs, Open in editor, Mark resolved and stage,
//! bound to `conflict.useOurs`, `conflict.useTheirs`, `comparison.openInEditor`, `conflict.markResolved`; shown while
//! `ChangesWorkflow::selected_is_conflict`; the sides named by `CherryPickBanner`'s `use_ours_text`/`use_theirs_text`)
//! and `CherryPickNote` (`CherryPickBanner::has_message_note`). The conflict rows themselves (the Conflict status
//! letter, the conflicted files first) are in `lists.rs` (`ChangesView.axaml`).

use gpui::{AnyElement, App};

/// The conflict tools, under the lists (C#: the `ChangesPane` grid's row 1). Nothing yet.
pub(super) fn conflict_tools(_cx: &App) -> Option<AnyElement> {
    None
}

/// The cherry-pick note, under the conflict tools (row 2). Nothing yet.
pub(super) fn cherry_pick_note(_cx: &App) -> Option<AnyElement> {
    None
}
