//! A notice in the status row's left part, in place of the path ("Stashed 3 files"), with up to two quiet buttons
//! right after its text ("Undo").
//!
//! TODO(port): `Views/StatusBar.axaml` (`IdleText` showing the notice, `NoticeButtons`) over `StatusViewModel`:
//! `has_notice`, the notice text, `notice_actions` and `has_notice_actions`. `location.rs` draws the path today; it
//! shows the notice instead while there is one.

use gpui::{AnyElement, App};

/// The notice's buttons, after its text. Nothing yet.
pub(super) fn notice_buttons(_cx: &App) -> Option<AnyElement> {
    None
}
