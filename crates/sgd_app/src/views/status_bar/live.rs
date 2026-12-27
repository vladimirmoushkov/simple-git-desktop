//! The status row's right part, over the comparison (C#: `StatusBar.axaml`'s `Busy` and `Error` panels).
//!
//! - Busy (the operation after 150 ms, and only while it runs): a spinner turning once in 0.9 s, the operation's text
//!   (at most 520 px, trimmed), a determinate 120 × 3 bar with its percent where Git reports progress, and Cancel while
//!   the operation can be cancelled (`workspace.cancelOperation`).
//! - Error: the warning icon, the headline (at most 640 px, trimmed; its tooltip is the full text), Details
//!   (`workspace.showErrorDetails`), a button that does something about it where there is one ("Bring them back"), and a Dismiss icon button ("Dismiss the error"). It stays until it is dismissed
//!   or the next operation starts.
//!
//! The left part's path stays where it is while this part works.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, Entity, IntoElement, ParentElement, SharedString, Styled, Transformation,
    Window, div, percentage, prelude::*, px,
};
use sgd_workspace::commands::workspace_commands;
use sgd_workspace::operations::OperationTracker;
use sgd_workspace::shell::StatusViewModel;

use super::{ChromeButton, Focuses, Shape, icon_glyph};
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::kit::{ic, icon, probe, tip};
use crate::palette::Palette;

struct Busy {
    text: SharedString,
    /// The bar's value (0 to 100) and the percent text, where Git reports progress.
    progress: Option<(f32, SharedString)>,
    cancel: Option<ChromeButton>,
}

struct Failure {
    text: SharedString,
    tooltip: SharedString,
    /// It passes by itself: drawn as a notice is.
    quiet: bool,
    action: Option<ChromeButton>,
    details: ChromeButton,
    dismiss: ChromeButton,
}

/// What the right part shows: busy, an error, or nothing (the view model's mode decides which).
pub(super) struct Right {
    busy: Option<Busy>,
    error: Option<Failure>,
}

impl Right {
    pub(super) fn of(
        status: &StatusViewModel,
        operations: &Entity<OperationTracker>,
        focus: &Focuses,
        _window: &Window,
        cx: &App,
    ) -> Right {
        let busy = status.is_busy().then(|| Busy {
            text: status.busy_text().clone(),
            progress: status
                .has_progress()
                .then(|| (status.progress_value() as f32, SharedString::from(status.progress_percent()))),
            cancel: status.can_cancel().then(|| {
                ChromeButton::bound(
                    "cancel-operation",
                    &focus.cancel,
                    Shape::Text,
                    "Cancel",
                    workspace_commands::CANCEL_OPERATION,
                    None,
                    cx,
                )
                .probe("status:cancel")
            }),
        });
        let error = status.is_error().then(|| Failure {
            text: status.error_text().clone(),
            tooltip: status.error_tooltip().clone(),
            quiet: status.error_is_quiet(),
            // (the notice's first button is never drawn beside an error: they share the focus handle)
            action: status.error_action().map(|action| {
                let mut a11y = A11y::button(action.label.clone());
                if let Some(tooltip) = &action.tooltip {
                    a11y = a11y.help(tooltip.clone());
                }
                let operations = operations.clone();
                let button =
                    ChromeButton::new("error-action", &focus.notice[0], Shape::Text, action.label.clone(), a11y)
                        .probe("status:error-action")
                        .on_press(move |window, cx| {
                            operations.update(cx, |tracker, cx| tracker.run_error_action(window, cx));
                        });
                match &action.tooltip {
                    Some(tooltip) => button.tooltip(tooltip.clone()),
                    None => button,
                }
            }),
            details: ChromeButton::bound(
                "error-details",
                &focus.details,
                Shape::Text,
                "Details",
                workspace_commands::SHOW_ERROR_DETAILS,
                None,
                cx,
            )
            .probe("status:details"),
            dismiss: ChromeButton::bound(
                "dismiss-error",
                &focus.dismiss,
                Shape::Icon,
                icon_glyph(ic::CLOSE, 12., true, Palette::get(cx)),
                workspace_commands::DISMISS_ERROR,
                Some("Dismiss the error"),
                cx,
            )
            .probe("status:dismiss"),
        });
        Right { busy, error }
    }

    pub(super) fn render(self, palette: &Palette) -> impl IntoElement + use<> {
        let palette = *palette;
        div()
            .flex_1()
            .min_w(px(0.))
            .pl(px(12.))
            .pr(px(6.))
            .pb(px(4.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .children(self.busy.map(|busy| busy_row(busy, &palette)))
            .children(self.error.map(|error| error_row(error, &palette)))
    }
}

fn busy_row(busy: Busy, palette: &Palette) -> gpui::Div {
    let palette = *palette;
    let (head, tail) = head_and_tail(&busy.text);
    div()
        .min_w(px(0.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .child(spinner(&palette))
        .child(
            div()
                .id("busy-text")
                .a11y(A11y::text(busy.text.clone()))
                .min_w(px(0.))
                .max_w(px(520.))
                .flex()
                .flex_row()
                .text_color(palette.chrome_text)
                .child(probe("status:busy"))
                .child(div().min_w(px(0.)).truncate().child(head))
                .children(tail.map(|tail| div().flex_none().child(tail))),
        )
        .children(busy.progress.map(|(value, percent)| {
            div()
                .flex()
                .flex_row()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .id("busy-progress")
                        .a11y(A11y::new(gpui::Role::ProgressIndicator, "Progress").value(percent.clone()))
                        .relative()
                        .w(px(120.))
                        .h(px(3.))
                        .flex_none()
                        .rounded(px(1.5))
                        .bg(palette.selector_bg)
                        .overflow_hidden()
                        .child(probe("status:progress"))
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative((value / 100.).clamp(0., 1.)))
                                .rounded(px(1.5))
                                .bg(palette.chrome_accent),
                        ),
                )
                .child(div().text_color(palette.chrome_muted).child(percent))
        }))
        .children(busy.cancel)
}

/// "Applying “a long name” · Downloading large files, 12 of 80 MB": what comes after the last " · " says how far it
/// is and stays whole; what is before it is cut short when the row is narrow.
fn head_and_tail(text: &SharedString) -> (SharedString, Option<SharedString>) {
    match text.rfind(" · ") {
        Some(at) => (text[..at].to_string().into(), Some(text[at..].to_string().into())),
        None => (text.clone(), None),
    }
}

fn error_row(error: Failure, palette: &Palette) -> gpui::Div {
    let palette = *palette;
    div()
        .min_w(px(0.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .child(icon(ic::ERROR, 13., if error.quiet { palette.chrome_muted } else { palette.chrome_danger }))
        .child(
            div()
                .id("error-text")
                .a11y(A11y::text(error.text.clone()))
                .min_w(px(0.))
                .max_w(px(640.))
                .truncate()
                .text_color(if error.quiet { palette.chrome_text } else { palette.chrome_danger })
                .tooltip(tip(error.tooltip))
                .child(probe("status:error"))
                .child(error.text),
        )
        .children(error.action)
        .child(error.details)
        .child(error.dismiss)
}

/// The accent arc that turns while Git works (C#: `Arc Classes="spinner"`, one turn in 0.9 s, linear).
fn spinner(palette: &Palette) -> impl IntoElement {
    icon(ic::SPINNER, 12., palette.chrome_accent).with_animation(
        "status-spinner",
        Animation::new(Duration::from_millis(900)).repeat(),
        |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
    )
}

#[cfg(test)]
mod tests {
    use super::head_and_tail;

    #[test]
    fn what_follows_the_last_separator_stays_whole() {
        let (head, tail) = head_and_tail(&"Applying “a · b” · Downloading large files, 12 of 80 MB".into());
        assert_eq!(head.as_ref(), "Applying “a · b”");
        assert_eq!(tail.as_deref(), Some(" · Downloading large files, 12 of 80 MB"));
        assert_eq!(head_and_tail(&"Cancelling…".into()), ("Cancelling…".into(), None));
    }
}
