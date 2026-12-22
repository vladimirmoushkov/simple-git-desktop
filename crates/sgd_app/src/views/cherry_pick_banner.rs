//! The cherry-pick banner: an amber band across the window under the status row while a cherry-pick is stopped.
//! Owner: agent C (docs/RUST.md, "Views").
//!
//! Port of `Views/CherryPickBannerView.axaml(.cs)` over `CherryPickBanner` (`shell.cherry_pick()`), shown while
//! `is_visible`: the warning icon, the headline (a polite live region), the steps ("✓ applied · ✗ stopped on · n more
//! after it"), the explanation, and Continue, Skip this commit and Abort… bound to their commands
//! (`cherry_pick_commands`). The primary button is the one `continue_is_default` / `skip_is_default` name.

use gpui::{
    Context, Entity, FocusHandle, IntoElement, ParentElement, Render, Styled, Subscription, Window, div, prelude::*, px,
};
use sgd_workspace::commands::cherry_pick_commands;
use sgd_workspace::workflow::{CherryPickBanner, CherryPickStep, CherryPickStepKind};

use crate::controls::ButtonKind;
use crate::controls::a11y::{A11y, AccessibleExt as _, LiveSetting};
use crate::kit::{ic, icon, tip};
use crate::palette::Palette;
use crate::views::command;
use crate::views::redraw_on;
use crate::views::sidebar_pane::{command_button, probed, text_node};

/// An entity the window shows between the status row and the body, uncached.
pub struct CherryPickBannerView {
    banner: Entity<CherryPickBanner>,
    /// Continue, Skip and Abort, each a tab stop.
    stops: [FocusHandle; 3],
    _subscriptions: Vec<Subscription>,
}

impl CherryPickBannerView {
    pub fn new(banner: Entity<CherryPickBanner>, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![redraw_on(&banner, cx)];
        // Continue is disabled while the conflicts are not resolved: the buttons follow the commands.
        if let Some(registry) = command::registry(cx) {
            subscriptions.push(redraw_on(&registry, cx));
        }
        let stops = std::array::from_fn(|_| cx.focus_handle().tab_stop(true));
        CherryPickBannerView { banner, stops, _subscriptions: subscriptions }
    }
}

fn step(index: usize, step: &CherryPickStep, palette: &Palette) -> impl IntoElement + use<> {
    let mark = match step.kind {
        CherryPickStepKind::Applied => Some(icon(ic::CHECK, 13., palette.success)),
        CherryPickStepKind::Stopped => Some(icon(ic::CLOSE, 13., palette.danger)),
        CherryPickStepKind::Remaining => None,
    };
    div()
        .id(("cherry-pick-step", index))
        .a11y(A11y::text(step.accessible_name()))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .mr(px(14.))
        .children(mark)
        .child(
            div()
                .max_w(px(460.))
                .min_w(px(0.))
                .truncate()
                .whitespace_nowrap()
                .text_size(px(12.))
                .text_color(palette.text_muted)
                .child(step.text.clone()),
        )
        .tooltip(tip(step.text.clone()))
}

impl Render for CherryPickBannerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let banner = self.banner.read(cx);
        if !banner.is_visible() {
            // An empty div takes no room in the window's column.
            return div().into_any_element();
        }
        let palette = *Palette::get(cx);
        let headline = banner.headline();
        let steps = banner.steps();
        let explanation = banner.explanation();
        let (continue_primary, skip_primary) = (banner.continue_is_default(), banner.skip_is_default());
        let kind = |primary: bool| if primary { ButtonKind::Primary } else { ButtonKind::Secondary };
        let continue_button = command_button(
            "cherry-pick-continue",
            cherry_pick_commands::CONTINUE,
            "Continue",
            kind(continue_primary),
            cx,
        )
        .focus(&self.stops[0])
        .min_width(80.);
        let skip_button =
            command_button("cherry-pick-skip", cherry_pick_commands::SKIP, "Skip this commit", kind(skip_primary), cx)
                .focus(&self.stops[1]);
        let abort_button =
            command_button("cherry-pick-abort", cherry_pick_commands::ABORT, "Abort…", ButtonKind::Danger, cx)
                .focus(&self.stops[2]);
        div()
            .id("cherry-pick-band")
            .flex_none()
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .border_b_1()
            .border_color(palette.warning_line)
            .bg(palette.warning_soft)
            .text_color(palette.text)
            .flex()
            .flex_row()
            .child(div().flex_none().mt(px(1.)).mr(px(10.)).child(icon(ic::WARNING, 16., palette.warning)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .justify_center()
                    .child(
                        div()
                            .id("cherry-pick-headline")
                            .a11y(A11y::status(headline.clone(), LiveSetting::Polite))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(headline),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .children(steps.iter().enumerate().map(|(ix, s)| step(ix, s, &palette))),
                    )
                    .children(explanation.map(|text| {
                        div()
                            .text_size(px(12.))
                            .text_color(palette.text_muted)
                            .child(text_node("cherry-pick-explanation", text))
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .ml(px(12.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(probed("cherry-pick:continue", continue_button))
                    .child(probed("cherry-pick:skip", skip_button))
                    .child(probed("cherry-pick:abort", abort_button)),
            )
            .into_any_element()
    }
}

#[cfg(any(test, feature = "selfcheck"))]
mod tests;
