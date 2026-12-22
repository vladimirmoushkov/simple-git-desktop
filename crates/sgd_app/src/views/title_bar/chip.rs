//! A selector chip with its flyout (C#: `Button.chip` in `TitleBar.axaml`): 30 px, medium surface, icon, the name
//! trimmed in the middle, chevron; for a submodule the repository chip also shows its superproject first, muted
//! ("platform ›"). The open chip shows its flyout under it, left edges aligned, 4 px below.

use gpui::{
    Anchor, Context, FocusHandle, FontWeight, InteractiveElement as _, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, anchored, deferred, div, point, prelude::*, px,
};

use super::{FlyoutKind, TitleBar};
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::controls::button::ring_visible;
use crate::kit::{icon, middle_text, probe, tip};
use crate::palette::Palette;
use crate::views::rows::chrome_ring;

/// What a chip shows.
pub(super) struct Chip {
    pub kind: FlyoutKind,
    pub id: &'static str,
    /// The accessible name (C#: `AutomationProperties.Name`); the text is its help text.
    pub name: &'static str,
    pub leading: &'static str,
    pub text: SharedString,
    /// The superproject of an open submodule, before the name ("platform ›").
    pub parent: Option<SharedString>,
    pub tooltip: SharedString,
    pub enabled: bool,
    pub width: f32,
    pub focus: FocusHandle,
}

impl TitleBar {
    pub(super) fn chip(&mut self, chip: Chip, palette: &Palette, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let Chip { kind, id, name, leading, text, parent, tooltip, enabled, width, focus } = chip;
        let open = self.flyout.as_ref().is_some_and(|f| f.kind == kind);
        let (bg, line) = if open {
            (palette.selector_open, palette.selector_line)
        } else if enabled {
            (palette.selector_bg, gpui::transparent_black())
        } else {
            (palette.chrome_hover, gpui::transparent_black())
        };
        let hover = palette.selector_hover;
        let (muted, fg) = if enabled {
            (palette.selector_muted, palette.selector_text)
        } else {
            (palette.chrome_muted, palette.chrome_muted)
        };
        let ring = ring_visible(&focus, window, cx);
        let button = div()
            .id(id)
            .a11y(A11y::button(name).help(text.clone()).expanded(open).disabled(!enabled))
            .track_focus(&focus)
            .occlude()
            // Keep clicks on the selector, but allow a real drag to start from it.
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    this.drag.pressed(this.chrome, event, window);
                    cx.stop_propagation();
                }),
            )
            .relative()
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
            .when(enabled, |d| {
                let pressed = palette.selector_open;
                d.cursor_pointer().when(!open, |d| d.hover(move |s| s.bg(hover))).active(move |s| s.bg(pressed))
            })
            .child(icon(leading, 16., muted).mr(px(8.)))
            .children(parent.map(|parent| {
                div()
                    .flex_none()
                    .max_w(px(160.))
                    .truncate()
                    .mr(px(6.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(muted)
                    .child(parent)
            }))
            .child(div().flex_1().min_w(px(0.)).flex().child(middle_text(text, fg).weight(FontWeight::SEMIBOLD)))
            // The chevron ends the chip (C#: the last, `Auto` column of the content grid); probed for the tests.
            .child(
                div()
                    .relative()
                    .flex_none()
                    .ml(px(6.))
                    .child(probe(format!("chip:{}:chevron", kind.name())))
                    .child(super::icons::chevron("selector-chevron", open, muted, cx)),
            )
            // (3 px: 2 outside the chip's own 1 px border)
            .when(ring, |d| d.child(chrome_ring(format!("chip:{}:ring", kind.name()), 3., palette)))
            .when(!open, |d| d.tooltip(tip(tooltip)))
            .when(enabled, |d| {
                d.on_click(cx.listener(move |this, click, window, cx| {
                    if !this.drag.consumes(click) {
                        this.toggle_flyout(kind, window, cx);
                    }
                }))
            });
        let view = self.flyout.as_ref().filter(|f| f.kind == kind).map(|f| f.view.any_view());
        div()
            .relative()
            .flex_none()
            .w(px(width))
            .flex()
            .child(probe(format!("chip:{}", kind.name())))
            .child(button)
            .children(view.map(|view| {
                deferred(
                    anchored()
                        .anchor(Anchor::TopLeft)
                        .snap_to_window_with_margin(px(8.))
                        .offset(point(px(0.), px(34.)))
                        .child(view),
                )
                .with_priority(1)
            }))
    }
}
