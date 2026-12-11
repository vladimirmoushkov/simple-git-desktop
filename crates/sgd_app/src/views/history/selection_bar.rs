//! The selection bar under the commit list while two or more commits are selected: Squash (or Cherry-pick on another
//! branch's history) and Clear the selection.
//!
//! TODO(port): `Views/HistoryView.axaml` (`SquashBar`: `SquashButton` bound to `history.squash`, whose tooltip says why
//! a squash is not possible; `CherryPickButton` bound to `history.cherryPick`; `ClearSelectionButton`), shown while
//! `HistoryWorkflow::show_squash_bar`. Also the commit list's context menu (`history.cherryPick`,
//! `history.copyCommitId`, `history.copyCommitMessage`, `history.showInTerminal`, `history.undoCommit`,
//! `history.squash`) and multi-selection with Ctrl and Shift.

use gpui::{AnyElement, App};

/// The bar, under the commit list. Nothing yet.
pub(super) fn selection_bar(_cx: &App) -> Option<AnyElement> {
    None
}
