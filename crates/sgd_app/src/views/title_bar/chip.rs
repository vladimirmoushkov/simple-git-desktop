//! A selector chip with its flyout (C#: `Button.chip` in `TitleBar.axaml`): 30 px, medium surface, icon,
//! middle-trimmed name, chevron; the open chip shows the `Selector` under it.

use gpui::{Anchor, Context, ParentElement, SharedString, Styled, anchored, deferred, div, point, prelude::*, px};

use super::{FlyoutKind, TitleBar};
use crate::kit::{ic, icon, middle_text, tip};
use crate::palette::Palette;

impl TitleBar {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn chip(
        &mut self,
        kind: FlyoutKind,
        id: &'static str,
        leading: &'static str,
        (text, tooltip): (SharedString, SharedString),
        enabled: bool,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let open = self.flyout.as_ref().is_some_and(|f| f.kind == kind);
        let (bg, line) = if open {
            (palette.selector_open, palette.selector_line)
        } else {
            (palette.selector_bg, gpui::transparent_black())
        };
        let hover = palette.selector_hover;
        let (muted, fg) = if enabled {
            (palette.selector_muted, palette.selector_text)
        } else {
            (palette.chrome_muted, palette.chrome_muted)
        };
        let chip = div()
            .id(id)
            .occlude()
            .flex()
            .flex_row()
            .items_center()
            .h(px(30.))
            .min_w(px(0.))
            .w_full()
            .pl(px(9.))
            .pr(px(7.))
            .rounded(px(6.))
            .border_1()
            .border_color(line)
            .bg(bg)
            .text_color(fg)
            .when(enabled, |d| d.cursor_pointer().when(!open, |d| d.hover(move |s| s.bg(hover))))
            .child(icon(leading, 16., muted).mr(px(8.)))
            .child(middle_text(text, fg).weight(gpui::FontWeight::SEMIBOLD))
            .child(icon(ic::CHEVRON_DOWN, 14., muted).ml(px(6.)))
            .when(!open, |d| d.tooltip(tip(tooltip)))
            .when(enabled, |d| {
                d.on_click(cx.listener(move |this, _, window, cx| this.toggle_flyout(kind, window, cx)))
            });
        let view = self.flyout.as_ref().filter(|f| f.kind == kind).map(|f| f.view.clone());
        div().relative().min_w(px(0.)).flex().when(kind == FlyoutKind::Repository, |d| d.flex_1()).child(chip).children(
            view.map(|view| {
                deferred(
                    anchored()
                        .anchor(Anchor::TopLeft)
                        .snap_to_window_with_margin(px(8.))
                        .offset(point(px(0.), px(34.)))
                        .child(view),
                )
                .with_priority(1)
            }),
        )
    }
}
