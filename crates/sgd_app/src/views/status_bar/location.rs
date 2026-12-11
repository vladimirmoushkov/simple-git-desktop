//! The status row's left part, over the sidebar (C#: `StatusBar.axaml`'s `Location`): the checkout's path (C#: `Idle`)
//! after the app icon, and the open-folder and open-terminal buttons at the sidebar's edge.

use gpui::{AnyElement, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px};

use super::status_button;
use crate::kit::{ic, tip};
use crate::palette::Palette;

/// `after_path`: what follows the path (the notice's buttons, Back), when shown.
pub(super) fn location(path: SharedString, after_path: [Option<AnyElement>; 2], palette: &Palette) -> impl IntoElement {
    div()
        .w(px(383.))
        .flex_none()
        .pl(px(76.))
        .pr(px(7.))
        .pb(px(4.))
        .flex()
        .flex_row()
        .items_center()
        .child(
            div()
                .id("idle-text")
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_color(palette.chrome_muted)
                .tooltip(tip(path.clone()))
                .child(path),
        )
        .children(after_path.into_iter().flatten())
        .child(
            div()
                .flex()
                .flex_row()
                .flex_none()
                .gap(px(2.))
                .ml(px(8.))
                .child(status_button("open-folder", ic::FOLDER_OPEN, Some("Open the checkout's folder"), palette))
                .child(status_button("open-terminal", ic::TERMINAL, Some("Open a terminal in the checkout"), palette)),
        )
}
