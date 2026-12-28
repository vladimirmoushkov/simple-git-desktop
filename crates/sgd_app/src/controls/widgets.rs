//! Small pieces the settings dialogs share: a group heading with its hairline, the inline spinner, a segmented
//! control's segment and the quiet panel that reports what was detected. Accessibility: the heading is a heading, the
//! panel's text and the status strip's text are text (the strip's is a polite live region, as C#'s status lines are),
//! a segment is a radio button inside a named radio group.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, ElementId, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled as _, Transformation, Window,
    div, percentage, prelude::*, px,
};

use super::a11y::{self, A11y, AccessibleExt as _, LiveSetting};
use crate::kit::{ic, icon, tip};
use crate::palette::Palette;

/// A group heading inside a dialog ("Remote", "About"): semibold 12 px text, then a hairline to the edge.
pub fn group_heading(text: impl Into<SharedString>, palette: &Palette) -> gpui::Stateful<gpui::Div> {
    let text: SharedString = text.into();
    div()
        .id(a11y::text_id("heading", &text))
        .a11y(A11y::heading(text.clone(), 2))
        .flex()
        .flex_row()
        .items_center()
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(text)
        .child(div().flex_1().ml(px(10.)).h(px(1.)).bg(palette.line))
}

/// The accent arc that turns while something runs (12 px).
pub fn spinner(id: impl Into<ElementId>, palette: &Palette) -> AnyElement {
    icon(ic::SPINNER, 12., palette.accent)
        .with_animation(id, Animation::new(Duration::from_millis(900)).repeat(), |svg, delta| {
            svg.with_transformation(Transformation::rotate(percentage(delta)))
        })
        .into_any_element()
}

/// What was detected for a choice: a quiet panel with a state icon (success or warning) and the text, which is
/// announced as it appears or changes (C#: `LiveSetting="Polite"`).
pub fn detection_panel(ok: bool, text: impl Into<SharedString>, palette: &Palette) -> gpui::Div {
    let text: SharedString = text.into();
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(8.))
        .rounded(px(6.))
        .bg(palette.panel_alt_bg)
        .px(px(10.))
        .py(px(7.))
        .text_size(px(12.))
        .child(div().flex_none().mt(px(1.)).child(if ok {
            icon(ic::SUCCESS, 14., palette.success)
        } else {
            icon(ic::WARNING, 14., palette.warning)
        }))
        .child(
            div()
                .id("detected")
                .a11y(A11y::status(text.clone(), LiveSetting::Polite))
                .flex_1()
                .min_w(px(0.))
                .child(text),
        )
}

type PressFn = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// One segment of a segmented control (the theme choice): an icon and a label; the chosen one sits on the surface in
/// the accent colour.
#[derive(IntoElement)]
pub struct Segment {
    id: ElementId,
    label: SharedString,
    icon: &'static str,
    selected: bool,
    tooltip: SharedString,
    accessible_name: Option<SharedString>,
    focus: Option<FocusHandle>,
    on_press: Option<PressFn>,
}

impl Segment {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: &'static str, selected: bool) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon,
            selected,
            tooltip: SharedString::default(),
            accessible_name: None,
            focus: None,
            on_press: None,
        }
    }

    /// The accessible name when it differs from the label ("Light theme" for "Light").
    pub fn accessible_name(mut self, name: impl Into<SharedString>) -> Self {
        self.accessible_name = Some(name.into());
        self
    }

    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = text.into();
        self
    }

    pub fn focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone().tab_stop(true));
        self
    }

    pub fn on_press(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Segment {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let Self { id, label, icon: path, selected, tooltip, accessible_name, focus, on_press } = self;
        let color = if selected { palette.accent } else { palette.text_muted };
        let ring = focus.as_ref().is_some_and(|focus| super::button::ring_visible(focus, window, cx));
        let mut segment = div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .h(px(24.))
            .px(px(10.))
            .rounded(px(4.))
            .text_size(px(13.))
            .text_color(color)
            .cursor_pointer()
            .when(selected, |d| d.bg(palette.surface_bg))
            .when(!selected, |d| d.hover(move |s| s.bg(palette.row_hover).text_color(palette.text)))
            .when(ring, |d| d.border_1().border_color(palette.focus_ring).child(crate::kit::reveal()))
            .a11y(A11y::radio(accessible_name.unwrap_or_else(|| label.clone()), selected))
            .child(icon(path, 14., color))
            .child(label);
        if !tooltip.is_empty() {
            segment = segment.tooltip(tip(tooltip));
        }
        if let Some(focus) = &focus {
            segment = segment.track_focus(focus);
        }
        if let Some(handler) = on_press {
            let handler = std::rc::Rc::new(handler);
            let click = handler.clone();
            let click_focus = focus.clone();
            segment = segment.on_click(move |_, window, cx| {
                if let Some(focus) = &click_focus {
                    window.focus(focus, cx);
                }
                click(window, cx)
            });
            // Space or Enter on the focused segment chooses it.
            segment = segment.on_action(move |_: &super::button::Press, window, cx| handler(window, cx));
        }
        segment.key_context("SgButton")
    }
}

/// The frame around the segments of one control: a radio group named `name` (the field label above it).
pub fn segments(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    palette: &Palette,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .a11y(A11y::new(gpui::Role::RadioGroup, name))
        .flex()
        .flex_row()
        .p(px(2.))
        .rounded(px(6.))
        .bg(palette.panel_alt_bg)
}

/// The inline busy strip of a dialog section: a spinner while work runs, the status text (red for an error) and an
/// optional button (Cancel) at the end. 22 px high at least. The text is a polite live region (C#: the strip's
/// `AutomationProperties.LiveSetting="Polite"` with the status as its name), so progress and results are announced.
pub fn status_strip(
    id: &'static str,
    working: bool,
    status: impl Into<SharedString>,
    error: bool,
    action: Option<AnyElement>,
    palette: &Palette,
) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .min_h(px(22.))
        .when(working, |d| d.child(div().flex_none().mr(px(8.)).child(spinner(id, palette))))
        .child({
            let status: SharedString = status.into();
            // Not `id` itself: the spinner's animation has that one.
            div()
                .id((id, 1usize))
                .a11y(A11y::status(status.clone(), LiveSetting::Polite))
                .flex_1()
                .min_w(px(0.))
                .text_size(px(12.))
                .text_color(if error { palette.danger } else { palette.text_muted })
                .child(status)
        })
        .children(action.map(|action| div().flex_none().ml(px(8.)).child(action)))
}
