//! The stash row (C#: `Sidebar.axaml`'s `StashRow`): a quiet 32 px row between the lists and the composer, shown
//! whenever the repository has stashes: the count, and how many come from the checked-out branch.

use gpui::{IntoElement, ParentElement, Styled, div, prelude::*, px};

use crate::kit::{badge, ic, icon};
use crate::palette::Palette;

pub fn stash_row(total: usize, here: usize, palette: &Palette) -> impl IntoElement + use<> {
    let palette = *palette;
    let hover = palette.row_hover;
    div()
        .id("stash-row")
        .flex_none()
        .w_full()
        .h(px(32.))
        .pl(px(12.))
        .pr(px(10.))
        .border_t_1()
        .border_color(palette.line)
        .flex()
        .flex_row()
        .items_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .child(icon(ic::ARCHIVE, 15., palette.text_muted))
        .child(div().ml(px(8.)).child("Stashes"))
        .child(div().ml(px(6.)).child(badge(total.to_string(), &palette)))
        .child(div().flex_1())
        .when(here > 0, |d| {
            d.child(
                div()
                    .ml(px(8.))
                    .mr(px(6.))
                    .text_size(px(11.))
                    .text_color(palette.accent)
                    .child(format!("{here} from this branch")),
            )
        })
        .child(icon(ic::CHEVRON_RIGHT, 14., palette.text_muted))
}
