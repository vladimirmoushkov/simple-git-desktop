//! The sync card: the commits to push and to pull, shown while the pointer is over the sync button (also while the
//! button is disabled), and the summary screen readers get as the button's help text.
//!
//! TODO(port): `Views/SyncCard.axaml(.cs)` over `SyncCardViewModel` (`sgd_workspace::shell`): one line (and the last
//! fetch under it when up to date), the sections ("2 commits to push to" and the upstream, trimmed in the middle),
//! 28 px commit rows with the captions in columns (author, ID, age), "and N more", the diverged footer. It opens from
//! `sync_button.rs`'s primary segment (C#: `SyncPrimaryArea` tracks the pointer); the menu's items there become the
//! commands (`sync.fetch`, `sync.pull`, `sync.push`, "Rewrite remote branch…").

use gpui::{AnyElement, App};

/// The card under the sync button, while it is open. Nothing yet.
pub(super) fn sync_card(_cx: &App) -> Option<AnyElement> {
    None
}
