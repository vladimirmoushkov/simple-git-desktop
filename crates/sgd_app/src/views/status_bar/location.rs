//! The status row's left part, over the sidebar (C#: `StatusBar.axaml`'s `Location`): the checkout's path (C#: `Idle`)
//! after the app icon, and the open-folder and open-terminal buttons at the sidebar's edge.

use gpui::{IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px};

use super::status_button;
use crate::kit::{ic, tip};
use crate::palette::Palette;

pub(super) fn location(path: SharedString, palette: &Palette) -> impl IntoElement {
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
