//! The band of a switch of branches that stopped halfway, with the buttons that finish it and go back. Shown under the other bands,
//! over `StoppedSwitchBanner` (`shell.stopped_switch()`). The C# edition has none.

use gpui::{
    Context, Entity, FocusHandle, IntoElement, ParentElement, Render, Styled, Subscription, Window, div, prelude::*, px,
};
use sgd_workspace::workflow::{StoppedSwitchBanner, finish_switch_text, go_back_text, stopped_switch_text};

use crate::controls::a11y::{A11y, AccessibleExt as _, LiveSetting};
use crate::controls::{Button, ButtonKind};
use crate::kit::{ic, icon, probe};
use crate::palette::Palette;
use crate::views::redraw_on;
use crate::views::sidebar_pane::probed;

const FINISH: &str = "stopped-switch:finish";
const GO_BACK: &str = "stopped-switch:go-back";

type Press = fn(&mut StoppedSwitchBanner, &mut Context<StoppedSwitchBanner>);

/// An entity the window shows between the status row and the body, uncached.
pub struct StoppedSwitchBannerView {
    banner: Entity<StoppedSwitchBanner>,
    /// The buttons, left to right, each a tab stop.
    stops: [FocusHandle; 2],
    _subscriptions: Vec<Subscription>,
}

impl StoppedSwitchBannerView {
    pub fn new(banner: Entity<StoppedSwitchBanner>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![redraw_on(&banner, cx)];
        StoppedSwitchBannerView {
            banner,
            stops: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            _subscriptions: subscriptions,
        }
    }
}

impl Render for StoppedSwitchBannerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let banner = self.banner.read(cx);
        let Some(stopped) = banner.stopped() else {
            // An empty div takes no room in the window's column.
            return div().into_any_element();
        };
        let palette = *Palette::get(cx);
        let text = stopped_switch_text(stopped);
        let blocked = banner.blocked(cx);
        let buttons = stopped.target.as_ref().map(|target| {
            let button = |id: &'static str, text: String, kind, stop: usize, press: Press| {
                let entity = self.banner.clone();
                let button = Button::new(id, text)
                    .kind(kind)
                    .enabled(blocked.is_none())
                    .focus(&self.stops[stop])
                    .on_press(move |_, cx| entity.update(cx, press));
                probed(id, if let Some(reason) = blocked.clone() { button.tooltip(reason) } else { button })
            };
            [
                button(FINISH, finish_switch_text(target), ButtonKind::Primary, 0, StoppedSwitchBanner::finish),
                button(GO_BACK, go_back_text(stopped), ButtonKind::Secondary, 1, StoppedSwitchBanner::go_back),
            ]
        });
        div()
            .id("stopped-switch-band")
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
            .items_center()
            .child(div().flex_none().mr(px(10.)).child(icon(ic::WARNING, 16., palette.warning)))
            .child(div().relative().flex_1().min_w(px(0.)).child(probe("stopped-switch:text")).child(
                div().id("stopped-switch-text").a11y(A11y::status(text.clone(), LiveSetting::Polite)).child(text),
            ))
            .children(buttons.map(|buttons| {
                div().flex_none().ml(px(12.)).flex().flex_row().items_center().gap(px(8.)).children(buttons)
            }))
            .into_any_element()
    }
}

#[cfg(any(test, feature = "selfcheck"))]
mod tests;
