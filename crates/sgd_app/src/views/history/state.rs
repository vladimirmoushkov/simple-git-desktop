//! The message over a History list (C#: `EmptyState` over `CommitList` and `CommitFiles`): centered, at most 360 px
//! wide, an error icon for an error, the text wrapped and read as a polite live region, and the one action button
//! ("Try again") when the state has one. `views::rows::state_overlay` is the text only; History's commit read can fail
//! with a retry, so it draws the whole control.

use gpui::{App, Div, Entity, ParentElement as _, SharedString, Styled as _, div, prelude::*, px};
use sgd_workspace::shell::ViewState;

use crate::controls::a11y::{A11y, AccessibleExt as _, LiveSetting};
use crate::controls::{Button, ButtonKind};
use crate::kit::{ic, icon};
use crate::palette::Palette;

/// The state's overlay when it shows one; `id` is unique among the window's elements ("commits-state").
pub(super) fn state_overlay(id: &'static str, state: &Entity<ViewState>, palette: &Palette, cx: &App) -> Option<Div> {
    let state = state.read(cx);
    if !state.is_visible() || state.message().is_empty() {
        return None;
    }
    let message: SharedString = state.message().clone();
    let action = match (state.action_label(), state.action()) {
        (Some(label), Some(action)) => Some((label.clone(), action.clone())),
        _ => None,
    };
    let column = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.))
        .max_w(px(360.))
        .m(px(16.))
        .children(state.is_error().then(|| icon(ic::ERROR, 18., palette.danger)))
        .child(
            div()
                .id((id, 0usize))
                .a11y(A11y::status(message.clone(), LiveSetting::Polite))
                .text_size(px(12.))
                .text_color(palette.text_muted)
                .text_center()
                .relative()
                .child(crate::kit::probe(format!("message:{id}")))
                .child(message),
        )
        .children(action.map(|(label, action)| {
            Button::new((id, 1usize), label).kind(ButtonKind::Secondary).on_press(move |window, cx| action(window, cx))
        }));
    Some(div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().child(column))
}
