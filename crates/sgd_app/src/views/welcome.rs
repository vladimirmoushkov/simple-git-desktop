//! What the window shows while no checkout is open. Owner: agent E.
//!
//! TODO(port): `Views/WelcomeView.axaml(.cs)`: over the sidebar and the comparison (C#: rows 2-3, all columns, while
//! `ShellViewModel::show_welcome`), Add existing, Clone and Initialize (access keys A, L, I, as the repository
//! flyout's footer), and the "No Git found" notice with Get Git (`workspace.getGit`) and Check again
//! (`workspace.checkGit`). Until then the comparison column says that the folder could not be opened, or how to open
//! one.

use gpui::{IntoElement, ParentElement, SharedString, Styled, div, px};

use crate::palette::Palette;

/// The message for the comparison column, if it shows one (`open_failed`: the last open failed; `show_welcome`: the
/// shell's `show_welcome`).
pub fn column_message(open_failed: bool, show_welcome: bool) -> Option<SharedString> {
    if open_failed {
        Some("This folder could not be opened as a Git checkout.".into())
    } else if show_welcome {
        Some("Open a repository: start the app with the checkout's path.".into())
    } else {
        None
    }
}

/// The message, centered in the column.
pub fn message_view(message: SharedString, palette: &Palette) -> impl IntoElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(13.))
        .text_color(palette.text_muted)
        .child(message)
}
