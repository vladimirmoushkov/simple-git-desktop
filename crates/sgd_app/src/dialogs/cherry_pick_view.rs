//! The body of the cherry-pick dialog: the commits in the order they are applied, how each copy is traced back, the
//! options behind a collapsed link (recording the source is on in every new dialog), the exact command line. Port of
//! `Views/Dialogs/CherryPickDialogView.axaml` (docs/DESIGN.md, "Dialogs").
//!
//! Accessibility (C#'s names): each commit row is text named by its `accessible_name` ("1. Subject, abc1234, Author");
//! the options link is a disclosure button named by its label; the check boxes have their names and hints as help
//! text; the record warning is a polite live region; the command line is named "Git command".

use gpui::{
    AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    Styled as _, Subscription, Window, div, prelude::*, px,
};
use sgd_workspace::dialogs::DialogModel as _;
use sgd_workspace::workflow::CherryPickDialog;

use crate::controls::a11y::{self, A11y, AccessibleExt as _, LiveSetting};
use crate::controls::{Button, ButtonKind, CheckBox, DropItem, Dropdown, DropdownEvent, hint_line};
use crate::kit::{ic, icon};
use crate::palette::Palette;

pub struct CherryPickView {
    dialog: Entity<CherryPickDialog>,
    options_toggle: FocusHandle,
    record_origin: FocusHandle,
    no_commit: FocusHandle,
    parent: Entity<Dropdown>,
    _subscriptions: Vec<Subscription>,
}

impl CherryPickView {
    pub fn new(dialog: Entity<CherryPickDialog>, cx: &mut Context<Self>) -> Self {
        let parent = cx.new(|cx| Dropdown::new("cherry-pick-parent", "Merge commit parent", cx));
        let subscriptions = vec![
            cx.observe(&dialog, |_, _, cx| cx.notify()),
            cx.subscribe(&parent, |this, _, event: &DropdownEvent, cx| {
                let DropdownEvent::Selected(key) = event;
                if let Ok(number) = key.parse::<u32>() {
                    this.dialog.update(cx, |dialog, cx| dialog.set_selected_parent(number, cx));
                }
            }),
        ];
        Self {
            dialog,
            options_toggle: cx.focus_handle().tab_stop(true),
            record_origin: cx.focus_handle().tab_stop(true),
            no_commit: cx.focus_handle().tab_stop(true),
            parent,
            _subscriptions: subscriptions,
        }
    }

    /// The first control a keyboard user reaches: the options link (the commit rows are not controls).
    pub fn first_focus(&self) -> Option<FocusHandle> {
        Some(self.options_toggle.clone())
    }
}

impl Render for CherryPickView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let dialog = self.dialog.read(cx);
        let busy = dialog.dialog().is_busy();
        let commits = dialog.commits.clone();
        let already_there = dialog.already_there_note().filter(|_| dialog.has_already_there());
        let trace = dialog.trace_text();
        let expanded = dialog.options_expanded();
        let options_label = dialog.options_label();
        let record_origin = dialog.record_origin();
        let show_warning = dialog.show_record_warning();
        let warning = dialog.record_warning();
        let no_commit = dialog.no_commit();
        let has_merge = dialog.has_merge();
        let parent_prompt = dialog.parent_prompt();
        let parent_problem = dialog.parent_problem();
        let choices: Vec<DropItem> = dialog
            .parent_choices()
            .iter()
            .map(|choice| DropItem::new(choice.number.to_string(), choice.label.clone()))
            .collect();
        let selected = dialog.selected_parent().map(|choice| choice.number.to_string().into());
        let changes_note = dialog.changes_note().filter(|_| dialog.has_changes());
        let command_line = dialog.command_line();
        self.parent.update(cx, |parent, cx| parent.sync(&choices, selected.as_ref(), !busy, cx));

        let rows = commits.into_iter().enumerate().map(|(index, commit)| {
            div()
                .id(("picked", index))
                .a11y(A11y::text(commit.accessible_name()))
                .flex()
                .flex_row()
                .items_center()
                .rounded(px(6.))
                .bg(palette.panel_bg)
                .px(px(10.))
                .py(px(7.))
                .child(
                    div()
                        .flex_none()
                        .min_w(px(12.))
                        .mr(px(10.))
                        .text_color(palette.text_muted)
                        .child(commit.number.to_string()),
                )
                .child(div().flex_1().min_w(px(0.)).truncate().child(commit.subject.clone()))
                .child(
                    div()
                        .flex_none()
                        .ml(px(12.))
                        .max_w(px(220.))
                        .truncate()
                        .font_family(crate::assets::MONO_FONT)
                        .text_size(px(12.))
                        .text_color(palette.text_muted)
                        .child(commit.meta()),
                )
        });
        let toggle_dialog = self.dialog.clone();
        let toggle = Button::new("cherry-pick-options", options_label)
            .kind(ButtonKind::Quiet)
            .expanded(expanded)
            .focus(&self.options_toggle)
            .tooltip(if expanded { "Hide the options" } else { "Show the options" })
            .content(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(if expanded { palette.text } else { palette.text_muted })
                    .child(icon(ic::CHEVRON_RIGHT, 13., if expanded { palette.text } else { palette.text_muted }).when(
                        expanded,
                        |svg| {
                            svg.with_transformation(gpui::Transformation::rotate(gpui::radians(
                                std::f32::consts::FRAC_PI_2,
                            )))
                        },
                    ))
                    .child(options_label),
            )
            .on_press(move |_, cx| toggle_dialog.update(cx, |dialog, cx| dialog.set_options_expanded(!expanded, cx)));

        let record_dialog = self.dialog.clone();
        let no_commit_dialog = self.dialog.clone();
        let option = |name: &'static str, hint: &'static str| {
            div()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(name))
                .child(div().text_size(px(12.)).text_color(palette.text_muted).child(hint))
        };
        let options = div()
            .mt(px(6.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(6.))
            .border_1()
            .border_color(palette.line)
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                CheckBox::new("cherry-pick-record", "Record where each commit came from", record_origin)
                    .help(CherryPickDialog::RECORD_HINT)
                    .focus(&self.record_origin)
                    .enabled(!busy)
                    .content(option("Record where each commit came from", CherryPickDialog::RECORD_HINT))
                    .on_toggle(move |checked, _, cx| {
                        record_dialog.update(cx, |dialog, cx| dialog.set_record_origin(checked, cx))
                    }),
            )
            .when(show_warning, |panel| {
                panel.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(8.))
                        .rounded(px(6.))
                        .bg(palette.warning_soft)
                        .border_1()
                        .border_color(palette.warning_line)
                        .px(px(10.))
                        .py(px(8.))
                        .child(div().flex_none().mt(px(1.)).child(icon(ic::WARNING, 15., palette.warning)))
                        .child(
                            div()
                                .id("record-warning")
                                .a11y(A11y::status(warning.clone(), LiveSetting::Polite))
                                .flex_1()
                                .min_w(px(0.))
                                .child(warning),
                        ),
                )
            })
            .child(
                CheckBox::new("cherry-pick-no-commit", "Stage the changes, don't commit", no_commit)
                    .help(CherryPickDialog::NO_COMMIT_HINT)
                    .focus(&self.no_commit)
                    .enabled(!busy)
                    .content(option("Stage the changes, don't commit", CherryPickDialog::NO_COMMIT_HINT))
                    .on_toggle(move |checked, _, cx| {
                        no_commit_dialog.update(cx, |dialog, cx| dialog.set_no_commit(checked, cx))
                    }),
            )
            .when(has_merge, |panel| {
                panel.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(palette.text_muted)
                                .child(a11y::text("parent-prompt", parent_prompt)),
                        )
                        .child(self.parent.clone())
                        .children(parent_problem.map(|problem| hint_line(problem, true, false, &palette))),
                )
            })
            .when(!has_merge, |panel| {
                panel.child(
                    div()
                        .text_size(px(12.))
                        .text_color(palette.text_muted)
                        .child(a11y::text("no-merge", CherryPickDialog::NO_MERGE_NOTE)),
                )
            });
        let _ = window;
        div()
            .flex()
            .flex_col()
            .child(div().flex().flex_col().gap(px(6.)).children(rows))
            .children(already_there.map(|note| {
                div().mt(px(8.)).text_size(px(12.)).text_color(palette.text_muted).child(a11y::text("already", note))
            }))
            .child(div().mt(px(8.)).text_size(px(12.)).text_color(palette.text_muted).child(a11y::text("trace", trace)))
            .child(div().mt(px(10.)).ml(px(-2.)).flex().flex_row().child(toggle))
            .when(expanded, |body| body.child(options))
            .children(changes_note.map(|note| {
                div().mt(px(12.)).text_size(px(12.)).text_color(palette.text_muted).child(a11y::text("changes", note))
            }))
            .child(
                div()
                    .id("command-line")
                    // Named as in C#; the command itself is the value (a label's name would be its text).
                    .a11y(A11y::new(gpui::Role::Document, "Git command").value(command_line.clone()).read_only(true))
                    .mt(px(12.))
                    .rounded(px(6.))
                    .bg(palette.panel_bg)
                    .px(px(10.))
                    .py(px(8.))
                    .font_family(crate::assets::MONO_FONT)
                    .text_size(px(12.))
                    .text_color(palette.text_muted)
                    .child(command_line),
            )
    }
}
