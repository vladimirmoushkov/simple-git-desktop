//! The shown commit's changed files (C#: the changed-files pane of `HistoryView.axaml`): the commit's subject with its
//! short ID and file counts and the copy-ID button, the parent picker for merges (`ParentPicker`), the filter box
//! (`FileFilterBox`) and the `CommitFiles` rows: 26 px like a Changes row, without the row action; a rename shows
//! "old → new", trimmed in the middle; the status letter is named by its word.

use std::sync::Arc;

use gpui::{
    Context, Div, Entity, FocusHandle, IntoElement, MouseButton, MouseDownEvent, ParentElement, Stateful, Styled,
    Window, div, prelude::*, px,
};
use sgd_workspace::commands::history_commands;
use sgd_workspace::workflow::FileItem;

use super::{HistoryTab, command_stop};
use crate::assets::MONO_FONT;
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::controls::{CommandMenu, DropItem, MenuEntry};
use crate::kit::{self, ic, icon_button, middle_text, path_text, tip};
use crate::palette::Palette;
use crate::text_input::field_frame;
use crate::views::command::{self, BindCommand as _};
use crate::views::rows::{Step, current_row_marks, selection_bar, status_letter};

/// The file list's context menu (C#: the `ContextFlyout` of `CommitFiles`).
pub(super) const FILE_MENU: &[MenuEntry] = &[
    MenuEntry::Command(history_commands::FILE_HISTORY),
    MenuEntry::Command(history_commands::BLAME),
    MenuEntry::Separator,
    MenuEntry::Command(history_commands::REVEAL_FILE),
    MenuEntry::Command(history_commands::OPEN_TERMINAL_HERE),
    MenuEntry::Command(history_commands::COPY_PATH),
    MenuEntry::Command(history_commands::OPEN_IN_EDITOR),
];

const PARENT_TIP: &str = "A merge commit has several parents: choose the one to compare with";

impl HistoryTab {
    /// The block between the pager and the files (margin 12, 8, 8, 6; 6 px apart): the commit's subject and copy
    /// button, the parent picker of a merge, and the filter.
    pub(super) fn commit_header(
        &self,
        palette: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        // The two pickers and the filter take the workflow's state first (they are updated with `cx` mutably).
        let (filter_enabled, parents, parent, is_merge) = {
            let history = self.history.read(cx);
            (
                history.can_filter_files(),
                history
                    .parent_choices()
                    .iter()
                    .map(|choice| DropItem::new(choice.id.clone(), choice.label.clone()))
                    .collect::<Vec<_>>(),
                history.selected_parent().map(|choice| gpui::SharedString::from(choice.id.clone())),
                history.is_merge(),
            )
        };
        self.file_filter.update(cx, |input, cx| input.set_disabled(!filter_enabled, cx));
        self.parent_picker.update(cx, |picker, cx| picker.sync(&parents, parent.as_ref(), is_merge, cx));
        let history = self.history.read(cx);
        let selected = history.selected_commit().cloned();
        // (nothing asks for a commit where none is listed)
        let hint = if history.commits().is_empty() { "" } else { "Select a commit" };
        let subject = selected.as_ref().map(|row| row.subject.clone()).unwrap_or_else(|| hint.into());
        let short_id = selected.as_ref().map(|row| row.short_id.clone()).unwrap_or_default();
        let tooltip = selected.as_ref().map(|row| row.tooltip.clone()).unwrap_or_default();
        let files_summary = history.files_summary().clone();
        let filter =
            field_frame(&self.file_filter, Some(ic::FILTER), window, cx).when(!filter_enabled, |d| d.opacity(0.6));
        let copy = command::command(history_commands::COPY_SHOWN_COMMIT_ID, cx);

        let merge = is_merge.then(|| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .child(
                    div()
                        .flex_none()
                        .mr(px(8.))
                        .text_size(px(11.))
                        .text_color(palette.text_muted)
                        .child(crate::controls::a11y::text("compare-with", "Compare with")),
                )
                .child(
                    div()
                        .id("parent-picker")
                        .flex_1()
                        .min_w(px(0.))
                        .tooltip(tip(PARENT_TIP))
                        .child(self.parent_picker.clone()),
                )
        });

        div()
            .flex_none()
            .ml(px(12.))
            .mr(px(8.))
            .mt(px(8.))
            .mb(px(6.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .child(
                        div()
                            .id("commit-header")
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .tooltip(tip(tooltip))
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(crate::controls::a11y::text("commit-subject", subject)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .text_size(px(11.))
                                    .text_color(palette.text_muted)
                                    .child(div().font_family(MONO_FONT).child(short_id))
                                    .when(!files_summary.is_empty(), |d| {
                                        d.child(div().whitespace_nowrap().child("  ·  "))
                                            .child(div().truncate().child(files_summary))
                                    }),
                            ),
                    )
                    .child(command_stop(
                        icon_button(
                            "copy-id",
                            ic::COPY,
                            14.,
                            22.,
                            palette.text_muted,
                            palette.row_hover,
                            palette.text,
                            4.,
                        )
                        .ml(px(4.))
                        .bind_command(history_commands::COPY_SHOWN_COMMIT_ID, cx)
                        .a11y(copy.a11y())
                        .child(kit::probe("copy-id")),
                        &self.stops[2],
                        history_commands::COPY_SHOWN_COMMIT_ID,
                        window,
                        cx,
                    )),
            )
            .children(merge)
            .child(filter)
    }

    /// The files list has the keyboard (Tab, or a press in it): Up and Down move in it, not in the commits.
    pub fn files_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        if self.comparing(cx) {
            return self.compare_pane.read(cx).files_focused(window, cx);
        }
        // (the search page has one list)
        if self.finding(cx) {
            return false;
        }
        self.files_focus.is_focused(window)
    }

    /// The arrows, Home, End and the page keys in the files list: another file of the shown commit.
    pub fn move_file_selection(&mut self, step: Step, cx: &mut Context<Self>) {
        if self.comparing(cx) {
            self.compare_pane.update(cx, |pane, cx| pane.move_file_selection(step, cx));
            return;
        }
        let history = self.history.read(cx);
        let files = history.visible_files().clone();
        let current =
            history.selected_file().and_then(|selected| files.iter().position(|item| Arc::ptr_eq(item, selected)));
        let Some(next) = step.from(current, files.len(), &self.files_scroll) else { return };
        self.select_file(next, cx);
        self.files_scroll.scroll_to_item(next, gpui::ScrollStrategy::Nearest);
        cx.notify();
    }

    /// The menu key and Shift+F10 while the files list has the keyboard: the menu of the shown file.
    pub fn open_file_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.comparing(cx) {
            return self.compare_pane.update(cx, |pane, cx| pane.open_menu(window, cx));
        }
        let history = self.history.read(cx);
        let Some(index) = history
            .selected_file()
            .and_then(|shown| history.visible_files().iter().position(|item| Arc::ptr_eq(item, shown)))
        else {
            return false;
        };
        let Some(bounds) = crate::views::probe::UiBounds::of(cx).get(&format!("file:{index}")) else {
            return false;
        };
        let at = gpui::point(bounds.left() + px(48.), bounds.center().y);
        self.file_menu.update(cx, |menu, cx| menu.open_at(at, FILE_MENU, window, cx));
        true
    }

    /// A click on a row of the commit's files: shows that file.
    pub fn select_file(&mut self, index: usize, cx: &mut Context<Self>) {
        let history = self.history.read(cx);
        let Some(file) = history.visible_files().get(index).cloned() else { return };
        if history.selected_file().is_some_and(|selected| Arc::ptr_eq(selected, &file)) {
            return;
        }
        self.selection_shown.mark();
        self.history.update(cx, |history, cx| history.select_file(Some(file), cx));
    }
}

/// A view that lists changed files: History, and "Compare branches" over it.
pub(super) trait FileRows: Sized + 'static {
    /// A press on row `index` shows that file.
    fn press_file(&mut self, index: usize, cx: &mut Context<Self>);
    /// The list's own focus.
    fn files_focus(&self) -> &FocusHandle;
    fn file_menu(&self) -> &Entity<CommandMenu>;
}

impl FileRows for HistoryTab {
    fn press_file(&mut self, index: usize, cx: &mut Context<Self>) {
        self.select_file(index, cx);
    }

    fn files_focus(&self) -> &FocusHandle {
        &self.files_focus
    }

    fn file_menu(&self) -> &Entity<CommandMenu> {
        &self.file_menu
    }
}

/// One row of a list of changed files (26 px); `list` names its probes.
#[allow(clippy::too_many_arguments)]
pub(super) fn commit_file_row<V: FileRows>(
    list: &'static str,
    view_index: usize,
    count: usize,
    row: &Arc<FileItem>,
    (selected, framed): (bool, bool),
    tooltips: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> Stateful<Div> {
    let palette = *palette;
    let hover = palette.row_hover;
    let rename = row.old_path.as_ref().map(|old| format!("{old} → {}", row.path));
    div()
        .id((list, view_index))
        .a11y(A11y::option(row.accessible_name(), view_index, count, selected))
        .w_full()
        .h(px(26.))
        .py(px(1.))
        .px(px(4.))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| this.press_file(view_index, cx)))
        // The menu opens on the press, as the commit list's does.
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                window.focus(this.files_focus(), cx);
                this.press_file(view_index, cx);
                this.file_menu().update(cx, |menu, cx| menu.open_at(event.position, FILE_MENU, window, cx));
                window.prevent_default();
            }),
        )
        .when(tooltips, |d| d.tooltip(tip(row.tooltip.clone())))
        .child(kit::probe(format!("{list}:{view_index}")))
        .child(
            div()
                .relative()
                .size_full()
                .rounded(px(4.))
                .pl(px(10.))
                .pr(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .when(selected, |d| d.bg(palette.row_selected))
                .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                .when(selected, |d| d.child(selection_bar(&palette)))
                // (only while the list has the keyboard: otherwise the current row is the commit's)
                .when(selected && framed, |d| d.children(current_row_marks(true, &palette)))
                .child(match rename {
                    Some(text) => {
                        div().flex_1().min_w(px(0.)).flex().child(middle_text(text, palette.text)).into_any_element()
                    }
                    None => path_text(row.name.clone(), row.directory.clone(), palette.text, palette.text_muted)
                        .into_any_element(),
                })
                .child(
                    status_letter(row, &palette)
                        .id(("status", view_index))
                        .a11y(A11y::group(row.status_word.clone()))
                        .ml(px(6.))
                        .mr(px(2.)),
                ),
        )
}
