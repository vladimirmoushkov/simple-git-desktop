//! The pieces around a dialog's fields. C#: `Label.field` (12 px, medium, muted, 4 px under), `TextBlock.hint`
//! (11.5 px, subtle, 4 px above; red as an error), the `TextBox` frame and the overlay scroll thumb.
//!
//! Accessibility: the label and the hint are text a reader can reach (C#: `Label` and `TextBlock` are in the automation
//! tree too). The label does not name the field by itself: give the field the same text as its name (every control
//! here takes it), and the hint as its help text where C# does (`A11y::help`, `TextInput::set_help`). Their ids come
//! from the text (`a11y::text_id`), so put each field in its own id scope when two could carry the same text.

use gpui::{
    AnyElement, App, Bounds, Div, Entity, Hsla, IntoElement, ParentElement as _, Pixels, ScrollHandle, SharedString,
    Styled as _, Window, canvas, div, fill, point, prelude::*, px, size,
};

use super::a11y::AccessibleExt as _;
use super::access_keys::{self, AccessKeys, Marked};
use super::button::focus_with_ring;

use super::a11y;
use crate::palette::Palette;
use crate::text_input::TextInput;

fn label_style(palette: &Palette) -> Div {
    div().mb(px(4.)).text_size(px(12.)).font_weight(gpui::FontWeight::MEDIUM).text_color(palette.text_muted)
}

/// A plain label without a target, for example "Detected on this computer".
pub fn field_label(text: impl Into<SharedString>, palette: &Palette) -> Div {
    let text: SharedString = text.into();
    label_style(palette).child(a11y::text(a11y::text_id("label", &text), text))
}

/// C# `Label.field` with a Target. The marker belongs to the label. The field keeps its own
/// plain name and help, and focusing it never activates its action or changes its value.
pub fn target_label(marked: &str, focus: gpui::FocusHandle, enabled: bool) -> impl IntoElement + use<> {
    TargetLabel { label: Marked::parse(marked), target: enabled.then_some(focus) }
}

#[derive(IntoElement)]
struct TargetLabel {
    label: Marked,
    target: Option<gpui::FocusHandle>,
}

impl gpui::RenderOnce for TargetLabel {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { label, target } = self;
        let mut spec = a11y::A11y::text(label.text.clone());
        if let Some(handle) = &target
            && let Some(key) = label.key()
            && access_keys::enabled_here()
        {
            let focus = handle.clone();
            AccessKeys::register(
                cx,
                key,
                Some(handle),
                std::rc::Rc::new(move |window, cx| {
                    focus_with_ring(&focus, window, cx);
                }),
            );
            spec = spec.shortcut(format!("Alt+{key}")).help(format!("(Alt+{key})"));
        }
        label_style(Palette::get(cx))
            .id(a11y::text_id("label", &label.text))
            .a11y(spec)
            .child(label.element(target.is_some() && access_keys::shown(window)))
    }
}

/// The muted line under a field, or its error in danger red. `indent` starts it under a check box's text.
pub fn hint_line(text: impl Into<SharedString>, error: bool, indent: bool, palette: &Palette) -> Div {
    let text: SharedString = text.into();
    div()
        .mt(px(if indent { 0. } else { 4. }))
        .when(indent, |d| d.ml(px(28.)))
        .text_size(px(11.5))
        .text_color(if error { palette.danger } else { palette.text_subtle })
        .child(a11y::text(a11y::text_id("hint", &text), text))
}

/// A hint whose changes are announced (C#: a hint `TextBlock` with `LiveSetting="Polite"`, such as "Copied to the
/// clipboard" under Copy diagnostics). `id` stays the same while the text changes.
pub fn live_hint_line(id: impl Into<gpui::ElementId>, text: impl Into<SharedString>, palette: &Palette) -> AnyElement {
    let text: SharedString = text.into();
    div()
        .id(id)
        .mt(px(4.))
        .text_size(px(11.5))
        .text_color(palette.text_subtle)
        .a11y(a11y::A11y::status(text.clone(), a11y::LiveSetting::Polite))
        .child(text)
        .into_any_element()
}

/// The frame of a text field (`TextBox`): 28 px high at least, 6 px radius, the accent border when focused, the
/// disabled surface when it is. `mono` is the code font at 12.5 px (`TextBox.mono`).
pub fn text_field(input: &Entity<TextInput>, mono: bool, window: &Window, cx: &App) -> Div {
    let palette = Palette::get(cx);
    let (focused, disabled) = {
        let input = input.read(cx);
        (input.focus_handle_ref().is_focused(window), input.is_disabled())
    };
    let (bg, border) = if disabled {
        (palette.panel_alt_bg, palette.line)
    } else if focused {
        (palette.field_bg, palette.focus_ring)
    } else {
        (palette.field_bg, palette.line_strong)
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .h(px(28.))
        .px(px(8.))
        .rounded(px(6.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .when(mono, |d| d.font_family(crate::assets::MONO_FONT).text_size(px(12.5)))
        .when(!mono, |d| d.text_size(px(13.)))
        .child(input.clone())
        .children(focused.then(crate::kit::reveal))
}

/// A thin overlay scroll thumb for a scrolling `div` (not draggable); nothing while the content fits. Put it beside
/// the scrolling element, after it: it is measured when it is painted, so it shows the content of this frame (read
/// while the view renders, the handle still holds the last frame's layout - another dialog's, with its scrollbar).
pub fn scroll_thumb(handle: &ScrollHandle, palette: &Palette) -> Option<AnyElement> {
    let handle = handle.clone();
    let color: Hsla = palette.scroll_thumb;
    let thumb = canvas(
        |_, _, _| {},
        move |area, (), window, _| {
            if let Some((top, height)) = thumb_span(&handle) {
                let origin = point(area.right() - px(4.), area.top() + top);
                window.paint_quad(fill(Bounds::new(origin, size(px(2.), height)), color).corner_radii(px(1.)));
            }
        },
    );
    Some(thumb.absolute().top_0().left_0().size_full().into_any_element())
}

/// The thumb's top and height in the viewport; `None` while the content fits.
fn thumb_span(handle: &ScrollHandle) -> Option<(Pixels, Pixels)> {
    let max = handle.max_offset().y;
    let viewport = handle.bounds().size.height;
    if max <= px(1.) || viewport <= px(0.) {
        return None;
    }
    let content = viewport + max;
    let thumb = (viewport * (viewport / content)).max(px(28.));
    let travel = (viewport - thumb).max(px(0.));
    Some((travel * ((-handle.offset().y) / max).clamp(0., 1.), thumb))
}
