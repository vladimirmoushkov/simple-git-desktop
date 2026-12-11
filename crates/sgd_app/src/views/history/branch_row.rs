//! "History of [branch ▾]": another branch's history, to cherry-pick its commits to the checked-out branch, and the
//! note while another branch is shown.
//!
//! TODO(port): `Views/HistoryView.axaml` (`BranchRow` with `BranchPicker`, its tooltip "Show another branch's history
//! to cherry-pick its commits to the checked-out branch", and `OtherBranchNote`) over `HistoryWorkflow`'s branch
//! choice (the checked-out branch first). Above the search box. The ● mark and the muted rows of commits the
//! checked-out branch already has belong to `commit_list.rs`.

use gpui::{AnyElement, App};

/// The branch row, over the search box. Nothing yet.
pub(super) fn branch_row(_cx: &App) -> Option<AnyElement> {
    None
}
