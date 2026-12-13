//! The app icon across the title and status rows (C#: `MainWindow`'s `AppIconButton`, a quiet chrome button bound to
//! `workspace.openProjectPage`): a 56 px picture with 2 px of hover surface around it. The window draws it over both
//! rows. Hidden on macOS, where the traffic lights take its corner.

use gpui::{
    App, InteractiveElement as _, IntoElement, ParentElement, StatefulInteractiveElement as _, Styled, div, img, px,
};

use super::chrome::Chrome;
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::kit::probe;
use crate::palette::Palette;
use crate::views::command::{self, BindCommand as _};
use sgd_workspace::commands::workspace_commands;

pub fn app_icon(palette: &Palette, cx: &App) -> Option<impl IntoElement> {
    if !Chrome::current().shows_app_icon() {
        return None;
    }
    let hover = palette.chrome_hover;
    let pressed = palette.selector_open;
    let view = command::command(workspace_commands::OPEN_PROJECT_PAGE, cx);
    let mut a11y = A11y::button(view.label.clone()).help(view.description.clone()).disabled(!view.enabled);
    if let Some(gesture) = view.gesture.clone() {
        a11y = a11y.shortcut(gesture);
    }
    Some(
        div()
            .id("app-icon")
            .a11y(a11y)
            .absolute()
            .left(px(6.))
            .top(px(4.))
            .size(px(60.))
            .p(px(2.))
            .rounded(px(15.))
            .occlude()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(pressed))
            .bind_command(workspace_commands::OPEN_PROJECT_PAGE, cx)
            .child(probe("app-icon"))
            .child(img("app-icon.png").size(px(56.)).rounded(px(14.))),
    )
}
