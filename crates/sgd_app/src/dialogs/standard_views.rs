//! The bodies of the confirmation, the message and the undo dialogs (C#: the `ConfirmationDialog` and `MessageDialog`
//! templates in `DialogHost.axaml`, and `UndoCommitDialogView`). They only show what the dialog holds; the host
//! draws the title, the status line and the buttons.
//!
//! Deviation: GPUI has no selectable text, so the message, its details and the target line cannot be selected as the
//! C# `SelectableTextBlock`s can; the message dialog has a "Copy" button that puts the message and the details on the
//! clipboard instead.
//!
//! Accessibility: the message, the target and the details are text a screen reader reads (C#: the `TextBlock`s and
//! `SelectableTextBlock`s, which are in the automation tree by themselves; the target is named by its text).

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::*, px,
};
use sgd_workspace::dialogs::MessageDialog;
use sgd_workspace::workflow::UndoCommitDialog;

use crate::controls::a11y::{self, A11y, AccessibleExt as _, text_id};
use crate::controls::{Button, ButtonKind, icon_button};
use crate::kit::{ic, icon, middle_text, tip};
use crate::palette::Palette;

type DrawBody = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// A body drawn by a closure from the dialog's state; it redraws whenever the dialog notifies.
pub struct FnBody {
    render: DrawBody,
    _subscription: Subscription,
}

impl FnBody {
    pub fn new<D: 'static>(
        dialog: &Entity<D>,
        render: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        Self { render: Rc::new(render), _subscription: cx.observe(dialog, |_, _, cx| cx.notify()) }
    }
}

impl Render for FnBody {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        (self.render)(window, cx)
    }
}

/// The exact thing an action applies to (a path, a branch, a commit), on its own line in the code font.
pub fn target_box(text: impl Into<SharedString>, palette: &Palette) -> gpui::Div {
    let text: SharedString = text.into();
    div()
        .rounded(px(6.))
        .bg(palette.panel_alt_bg)
        .px(px(10.))
        .py(px(7.))
        .font_family(crate::assets::MONO_FONT)
        .text_size(px(12.5))
        .child(a11y::text(text_id("target", &text), text))
}

/// [`target_box`] for several targets, one a line: a long one is cut in the middle, so that each stays a line; a
/// file name stays whole where it fits, so that paths of one folder can be told apart.
fn target_list(text: SharedString, palette: &Palette) -> gpui::Div {
    let lines = text.split('\n').map(|line| {
        let line = middle_text(line.to_string(), palette.text).path().family(crate::assets::MONO_FONT).size(12.5);
        div().flex().flex_row().min_w(px(0.)).child(line)
    });
    div()
        .rounded(px(6.))
        .bg(palette.panel_alt_bg)
        .px(px(10.))
        .py(px(7.))
        .child(div().id(text_id("target", &text)).a11y(A11y::text(text.clone())).flex().flex_col().children(lines))
}

/// A message and, when there is one, its target: the body of a confirmation. `also`: a second message with its list.
pub fn confirmation(
    message: SharedString,
    target: Option<SharedString>,
    also: Option<(SharedString, SharedString)>,
    also_whole: Option<SharedString>,
    palette: &Palette,
) -> AnyElement {
    let list = |target: SharedString| match target.contains('\n') {
        true => target_list(target, palette),
        false => target_box(target, palette),
    };
    let (more, more_list) = also.unzip();
    // (a long path is cut in the middle: the tooltip has it whole)
    let target = target
        .filter(|target| !target.is_empty())
        .map(|target| div().id("target-list").tooltip(tip(target.clone())).child(list(target)));
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(div().child(a11y::text("message", message)))
        .children(target)
        .children(more.map(|more| div().child(a11y::text("also", more))))
        .children(more_list.map(|said| match also_whole {
            Some(whole) => div().id("also-list").tooltip(tip(whole)).child(list(said)).into_any_element(),
            None => list(said).into_any_element(),
        }))
        .into_any_element()
}

/// "Undo the latest commit?": the commit, then where its changes go.
pub fn undo_commit(dialog: &UndoCommitDialog, palette: &Palette) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(target_box(dialog.target(), palette))
        .child(div().child(a11y::text("explanation", dialog.explanation())))
        .into_any_element()
}

/// The body of a `MessageDialog`: the message with the error icon, and an expandable details section.
pub fn message_body(
    dialog: &Entity<MessageDialog>,
    copy_focus: &FocusHandle,
    details_focus: &FocusHandle,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let palette = *Palette::get(cx);
    let (message, details, is_error, show_details) = {
        let dialog = dialog.read(cx);
        (dialog.message.clone(), dialog.details.clone(), dialog.is_error, dialog.show_details)
    };
    let toggle_dialog = dialog.clone();
    let copy_text = match &details {
        Some(details) => format!("{message}\n\n{details}"),
        None => message.to_string(),
    };
    let toggle = details.clone().map(|_| {
        Button::new("message-details", "Details")
            .focus(details_focus)
            .kind(ButtonKind::Quiet)
            .tooltip("Show the details")
            .accessible_name("Show details")
            .expanded(show_details)
            .content(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .text_color(if show_details { palette.text } else { palette.text_muted })
                    .child(
                        icon(ic::CHEVRON_RIGHT, 13., if show_details { palette.text } else { palette.text_muted })
                            .when(show_details, |svg| {
                                svg.with_transformation(gpui::Transformation::rotate(gpui::radians(
                                    std::f32::consts::FRAC_PI_2,
                                )))
                            }),
                    )
                    .child("Details"),
            )
            .on_press(move |_, cx| {
                toggle_dialog.update(cx, |dialog, cx| {
                    dialog.toggle_details();
                    cx.notify();
                })
            })
    });
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(8.))
                .when(is_error, |row| row.child(div().mt(px(1.)).child(icon(ic::ERROR, 16., palette.danger))))
                .child(div().flex_1().min_w(px(0.)).child(a11y::text("message", message)))
                .child(icon_button(
                    "message-copy",
                    ic::COPY,
                    "Copy the message and its details",
                    true,
                    true,
                    Some(copy_focus),
                    move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone())),
                    window,
                    cx,
                )),
        )
        .children(toggle.map(|toggle| div().flex().flex_row().child(toggle)))
        .children(details.filter(|_| show_details).map(|details| {
            div().rounded(px(6.)).bg(palette.panel_alt_bg).px(px(10.)).py(px(8.)).child(
                div()
                    .id("message-details-text")
                    .max_h(px(240.))
                    .overflow_scroll()
                    .font_family(crate::assets::MONO_FONT)
                    .text_size(px(12.))
                    .whitespace_nowrap()
                    .child(a11y::text("details", details)),
            )
        }))
        .into_any_element()
}
