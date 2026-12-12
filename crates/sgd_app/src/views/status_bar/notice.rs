//! A notice in the status row's left part, in place of the path ("Stashed 3 files"), with up to two quiet buttons
//! right after its text ("Undo", "Speed up" and "Not now", "Show", "Download" and "Skip this version"). Port of
//! `StatusBar.axaml`'s `NoticeButtons`: each button has its label as its accessible name and its tooltip as its help
//! text and tooltip; pressing it clears the notice and then runs its action (`OperationTracker::run_notice_action`).

use gpui::{AnyElement, App, Entity, FocusHandle, IntoElement, ParentElement, Styled, Window, div, px};
use sgd_workspace::operations::OperationTracker;
use sgd_workspace::shell::StatusViewModel;

use super::{ChromeButton, Shape};
use crate::controls::a11y::A11y;

/// The notice's buttons, or none while the idle text is not a notice or the row shows busy or an error.
pub(super) fn buttons(
    status: &StatusViewModel,
    operations: &Entity<OperationTracker>,
    focus: &[FocusHandle; 2],
    _window: &Window,
    _cx: &App,
) -> Option<AnyElement> {
    if !status.has_notice_actions() {
        return None;
    }
    let row = status.notice_actions().iter().zip(focus).enumerate().map(|(index, (action, focus))| {
        let label = action.label.clone();
        let tooltip = action.tooltip.clone();
        let mut a11y = A11y::button(label.clone());
        if let Some(tooltip) = &tooltip {
            a11y = a11y.help(tooltip.clone());
        }
        let operations = operations.clone();
        let mut button = ChromeButton::new(("notice-button", index), focus, Shape::Notice, label.clone(), a11y)
            .probe(format!("status:notice:{index}"))
            .on_press(move |window, cx| {
                operations.update(cx, |tracker, cx| tracker.run_notice_action(&label, window, cx));
            });
        if let Some(tooltip) = tooltip {
            button = button.tooltip(tooltip);
        }
        button
    });
    Some(div().flex().flex_row().gap(px(2.)).children(row).into_any_element())
}
