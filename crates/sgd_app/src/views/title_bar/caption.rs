//! The window's caption buttons (minimize, maximize or restore, close) at the title's right end (C#: the system's
//! caption buttons over `MainWindow`'s extended client area, `WindowChromeAdapter`).

use gpui::{Hsla, ParentElement, Stateful, Styled, WindowControlArea, div, prelude::*, px};

use crate::kit::icon;
use crate::palette::Palette;

pub(super) fn caption_button(
    id: &'static str,
    path: &'static str,
    area: WindowControlArea,
    close: bool,
    palette: &Palette,
) -> Stateful<gpui::Div> {
    let (hover_bg, hover_fg): (Hsla, Hsla) = if close {
        (palette.caption_close_hover, palette.caption_close_text)
    } else {
        (palette.chrome_hover, palette.chrome_text)
    };
    div()
        .id(id)
        .occlude()
        .window_control_area(area)
        .flex()
        .items_center()
        .justify_center()
        .w(px(46.))
        .h_full()
        .group("cap")
        .hover(move |s| s.bg(hover_bg))
        .child(icon(path, 10., palette.chrome_text).group_hover("cap", move |s| s.text_color(hover_fg)))
}
