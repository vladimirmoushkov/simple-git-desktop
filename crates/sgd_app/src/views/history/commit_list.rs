//! The commit list's rows (C#: the `Commits` list's item template in `HistoryView.axaml`, 44 px plus the list item's
//! 1 px margins): the subject with the marks (not pushed to the upstream, not on the checked-out branch), muted when
//! the checked-out branch already has the commit, then the short ID, the author and the age; the Undo row action on
//! the tip when it is eligible; multi-selection with Ctrl (Cmd) and Shift; the context menu; and the pager's buttons
//! under the list.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use gpui::{
    App, Context, Div, Hsla, Modifiers, MouseButton, MouseDownEvent, ParentElement, Pixels, Point, SharedString,
    Stateful, Styled, div, point, prelude::*, px,
};
use sgd_workspace::commands::{cherry_pick_commands, history_commands};
use sgd_workspace::workflow::{CommitItem, FileHistoryOf};

use super::HistoryTab;
use crate::assets::MONO_FONT;
use crate::controls::MenuEntry;
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::kit::{self, ic, icon, icon_button, tip};
use crate::palette::Palette;
use crate::views::ages;
use crate::views::command::{self, BindCommand as _};
use crate::views::rows::{current_row_marks, selection_bar};

/// The commit list's context menu (C#: the `ContextFlyout` of `CommitList`). Cherry-pick leads while another branch's
/// history is shown, undo and squash follow otherwise; the commands hide themselves where they do not apply.
const COMMIT_MENU: &[MenuEntry] = &[
    MenuEntry::Command(cherry_pick_commands::START),
    MenuEntry::Separator,
    MenuEntry::Command(history_commands::COPY_COMMIT_ID),
    MenuEntry::Command(history_commands::COPY_COMMIT_MESSAGE),
    MenuEntry::Command(history_commands::COPY_COMMIT_DETAILS),
    MenuEntry::Separator,
    MenuEntry::Command(history_commands::UNDO_COMMIT),
    MenuEntry::Command(history_commands::SQUASH_COMMITS),
];

/// A pager button (newer or older commits), bound to its command: muted while the command cannot execute.
pub(super) fn pager_button(
    id: &'static str,
    path: &'static str,
    command_id: &'static str,
    palette: &Palette,
    cx: &App,
) -> Stateful<Div> {
    let view = command::command(command_id, cx);
    let color = if view.enabled { palette.text_muted } else { palette.text_disabled };
    let button = icon_button(id, path, 14., 22., color, palette.row_hover, palette.text, 4.)
        .bind_command(command_id, cx)
        .a11y(view.a11y());
    if view.enabled { button } else { button.cursor_default() }
}

/// ●: a commit the checked-out branch lacks (History of another branch): a 7 px accent dot.
pub(super) fn missing_dot(palette: &Palette) -> Div {
    div().flex_none().size(px(7.)).rounded_full().bg(palette.accent)
}

impl HistoryTab {
    pub(super) fn render_commit_row(
        &self,
        view_index: usize,
        framed: bool,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let history = self.history.read(cx);
        let commits = history.commits();
        let count = commits.len();
        let row = commits.get(view_index)?.clone();
        let selected = history.selected_commits().iter().any(|item| Arc::ptr_eq(item, &row));
        // The list's active descendant: the commit the details show (the sidebar's handle keeps the focus).
        let primary = history.selected_commit().is_some_and(|shown| Arc::ptr_eq(shown, &row));
        let palette = *palette;
        let hover = palette.row_hover;
        let unpushed = row.is_unpushed();
        let missing = row.is_missing();
        // A commit the checked-out branch already has (or its change) is muted.
        let subject_color = if row.is_present() { palette.text_muted } else { palette.text };
        let can_undo = row.can_undo();
        let now = ages::now(cx);
        // A menu over the row has the pointer's attention: no tooltip behind it.
        let tooltips = !self.commit_menu.read(cx).is_open();
        Some(
            div()
                .id(("commit", view_index))
                .group("commit-row")
                .a11y(A11y::option(row.accessible_name(now), view_index, count, selected))
                .when(primary, |d| d.aria_active_descendant())
                .w_full()
                .h(px(46.))
                .py(px(1.))
                .px(px(4.))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        this.click_commit(view_index, event.modifiers, cx)
                    }),
                )
                // The menu opens on the press, as C#'s `ContextFlyout` does: the press hands the lists' handle the
                // focus first and keeps the window's own click-to-focus from taking it from the menu.
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        this.right_press(view_index, event.position, window, cx)
                    }),
                )
                .when(tooltips, |d| d.tooltip(tip(row.tooltip.clone())))
                .child(kit::probe(format!("commit:{view_index}")))
                .child(
                    div()
                        .relative()
                        .size_full()
                        .rounded(px(4.))
                        .pl(px(10.))
                        .pr(px(6.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .when(selected, |d| d.bg(palette.row_selected))
                        .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                        .when(selected, |d| d.child(selection_bar(&palette)))
                        .when(primary, |d| d.children(current_row_marks(framed, &palette)))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .when(unpushed, |d| {
                                            d.child(
                                                div()
                                                    .id(("unpushed", view_index))
                                                    .a11y(A11y::group("Not pushed"))
                                                    .flex_none()
                                                    .mr(px(6.))
                                                    .tooltip(tip("Not pushed to the upstream branch yet"))
                                                    .child(icon(ic::ARROW_UP, 12., palette.accent)),
                                            )
                                        })
                                        .when(missing, |d| {
                                            d.child(
                                                div()
                                                    .id(("missing", view_index))
                                                    .flex_none()
                                                    .ml(px(1.))
                                                    .mr(px(7.))
                                                    .tooltip(tip(
                                                        "Not on the checked-out branch: it can be cherry-picked",
                                                    ))
                                                    .child(missing_dot(&palette)),
                                            )
                                        })
                                        .child(
                                            div()
                                                .min_w(px(0.))
                                                .truncate()
                                                .text_color(subject_color)
                                                .child(row.subject.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .min_w(px(0.))
                                        .text_size(px(11.))
                                        .text_color(palette.text_muted)
                                        .child(div().flex_none().font_family(MONO_FONT).child(row.short_id.clone()))
                                        .child(
                                            div()
                                                .min_w(px(0.))
                                                .max_w(px(180.))
                                                .truncate()
                                                .whitespace_nowrap()
                                                .child(format!("  ·  {}  ·  ", row.author)),
                                        )
                                        .child(relative_time(view_index, &row, now))
                                        // (in one file's history: the other name it had in this commit)
                                        .children(row.was.clone().map(|was| {
                                            let link = row
                                                .renamed_to
                                                .clone()
                                                .map(|to| new_name_link(view_index, to, was.clone(), &palette, cx));
                                            let said = link.is_none().then(|| other_name(was, palette.text_muted));
                                            div()
                                                .min_w(px(0.))
                                                .flex()
                                                .flex_row()
                                                .whitespace_nowrap()
                                                .child(div().flex_none().child("  ·  "))
                                                .children(said)
                                                .children(link)
                                        })),
                                ),
                        )
                        .when(can_undo, |d| {
                            d.child(
                                div()
                                    .ml(px(4.))
                                    .mr(px(2.))
                                    .invisible()
                                    .when(selected, |d| d.visible())
                                    .group_hover("commit-row", |d| d.visible())
                                    .child(
                                        icon_button(
                                            ("undo", view_index),
                                            ic::UNDO,
                                            14.,
                                            22.,
                                            palette.text_muted,
                                            palette.row_selected_inactive,
                                            palette.text,
                                            4.,
                                        )
                                        .relative()
                                        .child(kit::probe(format!("undo:{view_index}")))
                                        .a11y(A11y::button("Undo commit"))
                                        .tooltip(tip("Undo this commit and keep its changes in this checkout…"))
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.undo_row(view_index, window, cx)
                                            }),
                                        ),
                                    ),
                            )
                        }),
                ),
        )
    }

    /// A click on a row (C#: the `ListBox`'s multiple selection): alone it selects that commit, with Ctrl (Cmd) it
    /// toggles it and with Shift it selects the stretch from the anchor; Ctrl+Shift adds the stretch.
    pub(super) fn click_commit(&mut self, index: usize, modifiers: Modifiers, cx: &mut Context<Self>) {
        let history = self.history.read(cx);
        let commits = history.commits().clone();
        let Some(item) = commits.get(index).cloned() else { return };
        let selected: Vec<Arc<CommitItem>> = history.selected_commits().to_vec();
        let shown = history.selected_commit().cloned();
        let is_selected = selected.iter().any(|candidate| Arc::ptr_eq(candidate, &item));
        let toggle = modifiers.secondary(cx);
        let (next, primary): (Vec<Arc<CommitItem>>, Option<Arc<CommitItem>>) = if modifiers.shift {
            let anchor = self
                .anchor
                .filter(|anchor| *anchor < commits.len())
                .or_else(|| {
                    shown.as_ref().and_then(|shown| commits.iter().position(|candidate| Arc::ptr_eq(candidate, shown)))
                })
                .unwrap_or(index);
            let (first, last) = (anchor.min(index), anchor.max(index));
            let stretch = &commits[first..=last];
            let mut next: Vec<Arc<CommitItem>> = if toggle {
                selected.iter().filter(|kept| !stretch.iter().any(|row| Arc::ptr_eq(row, kept))).cloned().collect()
            } else {
                Vec::new()
            };
            next.extend(stretch.iter().cloned());
            (next, Some(item))
        } else if toggle {
            self.anchor = Some(index);
            if is_selected {
                let next: Vec<_> = selected.iter().filter(|kept| !Arc::ptr_eq(kept, &item)).cloned().collect();
                let primary = shown
                    .filter(|shown| next.iter().any(|kept| Arc::ptr_eq(kept, shown)))
                    .or_else(|| next.first().cloned());
                (next, primary)
            } else {
                let mut next = selected;
                next.push(item.clone());
                (next, Some(item))
            }
        } else {
            self.anchor = Some(index);
            if is_selected && selected.len() == 1 && shown.as_ref().is_some_and(|shown| Arc::ptr_eq(shown, &item)) {
                return;
            }
            (vec![item.clone()], Some(item))
        };
        self.selection_shown.mark();
        self.suppress_scroll = true;
        self.history.update(cx, |history, cx| history.set_selection(next, primary, cx));
    }

    /// A right press on a row (C#: the list's `ContextFlyout`): a row outside the selection becomes the selection (the
    /// selection stays when it is in it), then the menu opens at the pointer.
    pub(super) fn right_press(
        &mut self,
        index: usize,
        position: Point<Pixels>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let history = self.history.read(cx);
        let Some(item) = history.commits().get(index).cloned() else { return };
        if !history.selected_commits().iter().any(|candidate| Arc::ptr_eq(candidate, &item)) {
            self.click_commit(index, Modifiers::none(), cx);
        }
        self.commit_menu.update(cx, |menu, cx| menu.open_at(position, COMMIT_MENU, window, cx));
        // The menu has the focus now: the window's own click-to-focus must not take it back.
        window.prevent_default();
    }

    /// The menu key and Shift+F10 on the list (C#: Avalonia opens the focused control's `ContextFlyout`): the menu
    /// opens by the commit the details show. False when there is none, or it is not on screen.
    pub fn open_context_menu(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> bool {
        if self.comparing(cx) {
            return self.compare_pane.update(cx, |pane, cx| pane.open_menu(window, cx));
        }
        if self.finding(cx) {
            return self.find_pane.update(cx, |pane, cx| pane.open_menu(window, cx));
        }
        let history = self.history.read(cx);
        let Some(index) =
            history.selected_commit().and_then(|shown| history.commits().iter().position(|c| Arc::ptr_eq(c, shown)))
        else {
            return false;
        };
        let Some(bounds) = crate::views::probe::UiBounds::of(cx).get(&format!("commit:{index}")) else {
            return false;
        };
        let at = point(bounds.left() + px(48.), bounds.center().y);
        self.right_press(index, at, window, cx);
        true
    }

    /// The Undo row action acts on its own row: select it, then run the command (which works on the selection).
    fn undo_row(&mut self, index: usize, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(item) = self.history.read(cx).commits().get(index).cloned() else { return };
        self.suppress_scroll = true;
        self.history.update(cx, |history, cx| history.set_selection(vec![item.clone()], Some(item), cx));
        command::execute(history_commands::UNDO_COMMIT, window, cx);
    }
}

/// "was src/old.rs" or "renamed to src/new.rs". Where the row has no room for it, the path is cut after the words, so
/// that the file's name stays.
fn other_name(said: SharedString, color: Hsla) -> impl IntoElement + use<> {
    let words = ["renamed to ", "copied from ", "was "].into_iter().find(|words| said.starts_with(words));
    kit::middle_text(said, color).size(11.).keep_head(words.map_or(0, str::len))
}

/// "renamed to src/new.rs": a press goes on with the history under that name, as Enter on the row does.
fn new_name_link(
    index: usize,
    to: String,
    said: SharedString,
    palette: &Palette,
    cx: &Context<HistoryTab>,
) -> impl IntoElement + use<> {
    div()
        .id(("new-name", index))
        .relative()
        .min_w(px(0.))
        .flex()
        .cursor_pointer()
        .child(kit::probe(format!("history:new-name:{index}")))
        .a11y(A11y::button(format!("Show the history of {to}")))
        .tooltip(tip(format!("Show the history of {to} (Enter)")))
        .child(other_name(said, palette.accent))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                // (the press is the link's, not the row's)
                cx.stop_propagation();
                this.history.update(cx, |history, cx| history.show_file_history(&to, FileHistoryOf::Shown, cx));
            }),
        )
}

/// The age ("5 days ago") with the absolute date in its tooltip (C#: `RelativeTime`).
fn relative_time(index: usize, row: &CommitItem, now: DateTime<Utc>) -> impl IntoElement + use<> {
    div().id(("age", index)).flex_none().tooltip(tip(row.absolute_date.clone())).child(row.age(now))
}
