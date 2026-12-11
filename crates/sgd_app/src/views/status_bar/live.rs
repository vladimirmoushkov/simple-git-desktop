//! The status row's right part, over the comparison (C#: `StatusBar.axaml`'s `Live`): busy (its text; the spinner,
//! progress bar and Cancel are not ported yet) and the error, which stays until it is dismissed.

use gpui::{App, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px};
use sgd_workspace::commands::workspace_commands;

use super::status_button;
use crate::kit::{ic, icon, tip};
use crate::palette::Palette;
use crate::views::command::BindCommand as _;

pub(super) fn live(
    error: Option<(SharedString, SharedString)>,
    busy: Option<SharedString>,
    palette: &Palette,
    cx: &App,
) -> impl IntoElement {
    let palette = *palette;
    div()
        .flex_1()
        .min_w(px(0.))
        .pl(px(12.))
        .pr(px(6.))
        .pb(px(4.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .when_some(error, |d, (text, tooltip)| {
            d.child(icon(ic::WARNING, 13., palette.chrome_danger))
                .child(
                    div()
                        .id("error-text")
                        .min_w(px(0.))
                        .max_w(px(640.))
                        .truncate()
                        .text_color(palette.chrome_danger)
                        .tooltip(tip(tooltip))
                        .child(text),
                )
                .child(
                    status_button("dismiss-error", ic::CLOSE, None, &palette)
                        .bind_command(workspace_commands::DISMISS_ERROR, cx),
                )
        })
        .when_some(busy, |d, text| d.child(div().truncate().text_color(palette.chrome_text).child(text)))
}
