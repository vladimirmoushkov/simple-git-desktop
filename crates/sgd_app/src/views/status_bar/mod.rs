//! The status row, 24 px under the title. Port of `Views/StatusBar.axaml(.cs)` over the shell's `StatusViewModel`. It
//! is two parts split at the sidebar seam, as in C#: on the left the path (or a notice) with the folder and terminal
//! buttons (`location.rs`); on the right, over the comparison, busy and errors (`live.rs`).
//!
//! Owner: agent E. The notice and its buttons are `notice.rs`, the way back from a submodule `back.rs`; busy's
//! spinner, progress and Cancel, and the error's Details are still to port in `live.rs`
//! (TODO(port): `StatusBar.axaml`'s `Busy` and `Error`).
//!
//! An entity embedded as a cached area (`views::area`): it draws again only when the status view model (or the
//! registry, through its bound commands) changes, not on every frame of the window.

mod back;
mod live;
mod location;
mod notice;

use gpui::{Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription, Window, div, px};
use sgd_workspace::shell::StatusViewModel;

use crate::palette::Palette;
use crate::views::probe::probe_scope;

pub struct StatusBar {
    status: Entity<StatusViewModel>,
    _subscriptions: Vec<Subscription>,
}

impl StatusBar {
    pub fn new(status: Entity<StatusViewModel>, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![crate::views::redraw_on(&status, cx)];
        if let Some(registry) = crate::views::command::registry(cx) {
            subscriptions.push(crate::views::redraw_on(&registry, cx));
        }
        StatusBar { status, _subscriptions: subscriptions }
    }

    /// The layout the window gives the cached area.
    pub fn area_style() -> gpui::StyleRefinement {
        gpui::StyleRefinement::default().flex_none().w_full().h(px(24.))
    }
}

impl Render for StatusBar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let status = self.status.read(cx);
        let path = status.idle_text().clone();
        let error = status.is_error().then(|| (status.error_text().clone(), status.error_tooltip().clone()));
        let busy = status.is_busy().then(|| status.busy_text().clone());
        probe_scope(
            cx.entity_id(),
            div()
                .size_full()
                .flex()
                .flex_row()
                .text_size(px(12.))
                .child(location::location(path, [notice::notice_buttons(cx), back::back_button(cx)], &palette))
                .child(live::live(error, busy, &palette, cx)),
        )
    }
}

/// A small chrome button of the status row (22 × 20, the icon brightens on hover).
pub(super) fn status_button(
    id: &'static str,
    path: &'static str,
    tooltip: Option<&'static str>,
    palette: &Palette,
) -> gpui::Stateful<gpui::Div> {
    use gpui::prelude::*;
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(22.))
        .h(px(20.))
        .rounded(px(4.))
        .cursor_pointer()
        .group("sb")
        .hover({
            let bg = palette.chrome_hover;
            move |s| s.bg(bg)
        })
        .when_some(tooltip, |d, tooltip| d.tooltip(crate::kit::tip(tooltip)))
        .child(crate::kit::icon(path, 14., palette.chrome_muted).group_hover("sb", {
            let fg = palette.chrome_text;
            move |s| s.text_color(fg)
        }))
}
