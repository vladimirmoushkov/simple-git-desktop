//! The composer under the lists: the message box with its expand button, the identity chip and the Commit button.
//! Port of `Views/ComposerView.axaml` (drawn only so far: the message editor, the identity picker and the button's
//! states are not ported yet).

use gpui::{IntoElement, ParentElement, Styled, div, prelude::*, px};
use sgd_core::Identity;

use crate::kit::{ic, icon, icon_button, middle_text};
use crate::palette::Palette;

pub(super) fn composer(branch: &str, identity: Option<&Identity>, palette: &Palette) -> impl IntoElement + use<> {
    let palette = *palette;
    let (name, initials) = match identity {
        Some(identity) => {
            let initials: String = identity
                .name
                .split_whitespace()
                .filter_map(|w| w.chars().next())
                .take(2)
                .flat_map(|c| c.to_uppercase())
                .collect();
            (identity.name.clone(), initials)
        }
        None => ("Set your name and email".to_string(), "?".to_string()),
    };
    let has_identity = identity.is_some();
    div()
        .flex_none()
        .w_full()
        .p(px(8.))
        .border_t_1()
        .border_color(palette.line)
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .relative()
                .w_full()
                .h(px(64.))
                .rounded(px(6.))
                .bg(palette.field_bg)
                .border_1()
                .border_color(palette.line_strong)
                .px(px(8.))
                .py(px(8.))
                .text_color(palette.text_subtle)
                .child("Commit message")
                .child(div().absolute().top(px(4.)).right(px(4.)).child(icon_button(
                    "expand-editor",
                    ic::EXPAND,
                    13.,
                    22.,
                    palette.text_muted,
                    palette.row_hover,
                    palette.text,
                    4.,
                ))),
        )
        .child(
            div()
                .id("identity-chip")
                .flex()
                .flex_row()
                .items_center()
                .self_start()
                .h(px(28.))
                .min_w(px(57.))
                .max_w_full()
                .pl(px(4.))
                .pr(px(6.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover({
                    let hover = palette.row_hover;
                    move |s| s.bg(hover)
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_none()
                        .size(px(20.))
                        .mr(px(7.))
                        .rounded_full()
                        .bg(palette.accent_soft)
                        .text_size(px(9.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.accent)
                        .child(initials),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .mr(px(7.))
                        .text_color(if has_identity { palette.text } else { palette.text_subtle })
                        .child(name),
                )
                .child(icon(ic::CHEVRON_DOWN, 13., palette.text_subtle)),
        )
        .child(
            div()
                .id("commit-button")
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .w_full()
                .h(px(32.))
                .rounded(px(6.))
                .bg(palette.accent)
                .text_color(palette.accent_text)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .cursor_pointer()
                .hover({
                    let hover = palette.accent_hover;
                    move |s| s.bg(hover)
                })
                .px(px(8.))
                .child(div().flex_none().child("Commit to"))
                .child(
                    div()
                        .ml(px(4.))
                        .min_w(px(0.))
                        .flex()
                        .child(middle_text(branch.to_string(), palette.accent_text).weight(gpui::FontWeight::SEMIBOLD)),
                ),
        )
}
