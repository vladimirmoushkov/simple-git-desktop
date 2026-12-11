//! The pieces around a dialog's fields. C#: `Label.field` (12 px, medium, muted, 4 px under), `TextBlock.hint`
//! (11.5 px, subtle, 4 px above; red as an error), the `TextBox` frame and the overlay scroll thumb.

use gpui::{
    AnyElement, App, Div, Entity, Hsla, IntoElement, ParentElement as _, ScrollHandle, SharedString, Styled as _,
    Window, div, prelude::*, px,
};

use crate::palette::Palette;
use crate::text_input::TextInput;

/// The label above a field.
pub fn field_label(text: impl Into<SharedString>, palette: &Palette) -> Div {
    div()
        .mb(px(4.))
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(palette.text_muted)
        .child(text.into())
}

/// The muted line under a field, or its error in danger red. `indent` starts it under a check box's text.
pub fn hint_line(text: impl Into<SharedString>, error: bool, indent: bool, palette: &Palette) -> Div {
    div()
        .mt(px(if indent { 0. } else { 4. }))
        .when(indent, |d| d.ml(px(28.)))
        .text_size(px(11.5))
        .text_color(if error { palette.danger } else { palette.text_subtle })
        .child(text.into())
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
}

/// A thin overlay scroll thumb for a scrolling `div` (not draggable); `None` while the content fits.
pub fn scroll_thumb(handle: &ScrollHandle, palette: &Palette) -> Option<AnyElement> {
    let max = handle.max_offset().y;
    let viewport = handle.bounds().size.height;
    if max <= px(1.) || viewport <= px(0.) {
        return None;
    }
    let content = viewport + max;
    let thumb = (viewport * (viewport / content)).max(px(28.));
    let travel = (viewport - thumb).max(px(0.));
    let top = travel * ((-handle.offset().y) / max).clamp(0., 1.);
    let color: Hsla = palette.scroll_thumb;
    Some(div().absolute().right(px(2.)).top(top).w(px(6.)).h(thumb).rounded(px(3.)).bg(color).into_any_element())
}
