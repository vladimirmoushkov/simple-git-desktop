//! The body of the squash dialog: the exact range, the commits it replaces and the combined message to edit. Port of
//! `Views/Dialogs/SquashDialogView.axaml`.
//! Primary+Enter squashes from anywhere in the body, as it commits in the commit editor; Enter is a new line.
//! Accessibility: the range is text, each commit a line of text, the box is "Commit message" and the hint is text.

use gpui::{
    AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};
use sgd_workspace::dialogs::{DialogActions as _, DialogModel as _};
use sgd_workspace::workflow::SquashDialog;

use super::commit_editor_view::Commit;
use super::standard_views::target_box;
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::controls::text_area::AreaHeight;
use crate::controls::{TextArea, TextAreaEvent, hint_line, target_label};
use crate::palette::Palette;

pub struct SquashView {
    dialog: Entity<SquashDialog>,
    area: Entity<TextArea>,
    _subscriptions: Vec<Subscription>,
}

impl SquashView {
    pub fn new(dialog: Entity<SquashDialog>, cx: &mut Context<Self>) -> Self {
        let area = cx.new(|cx| TextArea::new("Commit message", "", cx).mono().height(AreaHeight::Between(140., 260.)));
        // C#: the text box is filled by binding and keeps its caret at the start.
        let message = dialog.read(cx).message().to_string();
        area.update(cx, |area, cx| {
            area.sync_text(&message, cx);
            area.set_caret(0, cx);
        });
        let subscriptions = vec![
            cx.observe(&dialog, |_, _, cx| cx.notify()),
            cx.subscribe(&area, |this, area, _: &TextAreaEvent, cx| {
                let text = area.read(cx).text().to_string();
                this.dialog.update(cx, |dialog, cx| dialog.set_message(&text, cx));
            }),
        ];
        Self { dialog, area, _subscriptions: subscriptions }
    }

    pub fn first_focus(&self, cx: &gpui::App) -> Option<FocusHandle> {
        Some(self.area.read(cx).focus_handle(cx))
    }

    fn squash(&mut self, _: &Commit, _window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.read(cx).can_accept(cx) {
            self.dialog.accept(cx);
        }
    }
}

impl Render for SquashView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let (range, commits, message, hint, missing, busy) = {
            let dialog = self.dialog.read(cx);
            (
                dialog.range_text(),
                dialog.commits.clone(),
                dialog.message().to_string(),
                dialog.message_hint(),
                dialog.message_missing(),
                dialog.dialog().is_busy(),
            )
        };
        self.area.update(cx, |area, cx| {
            area.sync_text(&message, cx);
            area.set_disabled(busy, cx);
        });
        div()
            .key_context("SgCommitEditor")
            .on_action(cx.listener(Self::squash))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(target_box(range, &palette))
            .child(div().id("squash-commits").max_h(px(96.)).overflow_y_scroll().flex().flex_col().children(
                commits.into_iter().enumerate().map(|(index, commit)| {
                    let spoken = format!("{} {}", commit.short_id, commit.subject);
                    div()
                        .id(("squashed", index))
                        .a11y(A11y::text(spoken))
                        .flex()
                        .flex_row()
                        .py(px(1.))
                        .text_size(px(11.))
                        .text_color(palette.text_muted)
                        .child(
                            div().flex_none().mr(px(8.)).font_family(crate::assets::MONO_FONT).child(commit.short_id),
                        )
                        .child(div().flex_1().min_w(px(0.)).truncate().child(commit.subject))
                }),
            ))
            .child(
                div()
                    .child(target_label("Commit _message", self.area.read(cx).focus_handle(cx), !busy))
                    .child(self.area.clone())
                    .child(hint_line(hint, missing, false, &palette)),
            )
    }
}
