//! The app icon across the title and status rows (C#: `MainWindow`'s `AppIconButton`, a quiet chrome button): a
//! 56 px picture with 2 px of hover surface around it. The window draws it over both rows.

use gpui::{IntoElement, ParentElement, Styled, div, img, prelude::*, px};

use crate::kit::tip;
use crate::palette::Palette;

pub fn app_icon(palette: &Palette) -> impl IntoElement {
    let hover = palette.chrome_hover;
    div()
        .id("app-icon")
        .absolute()
        .left(px(6.))
        .top(px(4.))
        .size(px(60.))
        .p(px(2.))
        .rounded(px(8.))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .tooltip(tip("Simple Git Desktop on GitHub"))
        .child(img("app-icon.png").size(px(56.)))
}
