//! The way back from an open submodule to its superproject, after the path in the status row's left part.
//!
//! TODO(port): `Views/StatusBar.axaml` (`BackToSuperprojectButton`) over `StatusViewModel::show_back` and `back_text`,
//! and its command. The title's repository chip shows the superproject first then (`title_bar`, agent A).

use gpui::{AnyElement, App};

/// The Back button, while a submodule is open. Nothing yet.
pub(super) fn back_button(_cx: &App) -> Option<AnyElement> {
    None
}
