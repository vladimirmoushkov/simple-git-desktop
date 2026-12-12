//! The way back from an open submodule to its superproject, after the path in the status row's left part. Port of
//! `StatusBar.axaml`'s `BackToSuperprojectButton`: a quiet accent button, a chevron and "Back to platform", bound to
//! `submodules.back` (its label is the button's name, its tooltip and help the command's). The title's repository
//! chip shows the superproject first then (`title_bar`, agent A).

use gpui::{AnyElement, App, FocusHandle, IntoElement, ParentElement, Styled, Window, div, px};
use sgd_workspace::commands::submodule_commands;
use sgd_workspace::shell::StatusViewModel;

use super::{ChromeButton, Shape};
use crate::kit::ic;

/// The Back button, while a submodule is open and the row shows the path or a notice.
pub(super) fn button(status: &StatusViewModel, focus: &FocusHandle, _window: &Window, cx: &App) -> Option<AnyElement> {
    if !status.show_back() {
        return None;
    }
    let content = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .child(crate::kit::icon(ic::CHEVRON_LEFT, 12., crate::palette::Palette::get(cx).chrome_accent))
        .child(status.back_text().clone());
    // The accessible name is the command's label ("Back"), as in C# (`CommandBinder` names the button); the text beside
    // the chevron says where to.
    Some(
        ChromeButton::bound(
            "back-to-superproject",
            focus,
            Shape::Notice,
            content,
            submodule_commands::BACK_TO_SUPERPROJECT,
            None,
            cx,
        )
        .probe("status:back")
        .into_any_element(),
    )
}
