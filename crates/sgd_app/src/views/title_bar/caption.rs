//! The window's caption buttons (minimize, maximize or restore, close) at the title's right end (C#: the 46 × 44
//! `Button.caption` of `TitleBar.axaml`, wired by `WindowChromeAdapter`). Where Windows hit-tests them
//! (`window_control_area`) the system does the work (snap layouts, the hover and press states); with client decorations
//! (Linux) the click does it. Close goes through the close guard (`TitleBar::request_close`) in both.

use std::rc::Rc;

use gpui::{
    App, Hsla, InteractiveElement as _, ParentElement, SharedString, Stateful, StatefulInteractiveElement as _, Styled,
    Window, WindowControlArea, div, prelude::*, px,
};

use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::kit::{icon, probe, tip};
use crate::palette::Palette;

/// What a caption button does when it is clicked (client decorations only).
pub(super) type CaptionAction = Rc<dyn Fn(&mut Window, &mut App)>;

pub(super) fn caption_button(
    id: &'static str,
    name: impl Into<SharedString>,
    path: &'static str,
    area: WindowControlArea,
    close: bool,
    palette: &Palette,
    action: Option<CaptionAction>,
) -> Stateful<gpui::Div> {
    let name: SharedString = name.into();
    let (hover_bg, hover_fg): (Hsla, Hsla) = if close {
        (palette.caption_close_hover, palette.caption_close_text)
    } else {
        (palette.chrome_hover, palette.chrome_text)
    };
    div()
        .id(id)
        .a11y(A11y::button(name.clone()))
        .tooltip(tip(name))
        .occlude()
        .relative()
        .window_control_area(area)
        .flex()
        .items_center()
        .justify_center()
        .w(px(46.))
        .h_full()
        .group("cap")
        .hover(move |s| s.bg(hover_bg))
        .when_some(action, |d, action| d.cursor_pointer().on_click(move |_, window, cx| action(window, cx)))
        .child(probe(format!("caption:{id}")))
        .child(icon(path, 10., palette.chrome_text).group_hover("cap", move |s| s.text_color(hover_fg)))
}
