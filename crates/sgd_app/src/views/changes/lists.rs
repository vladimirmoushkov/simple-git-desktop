//! The two Changes lists, Unstaged and Staged: a header with the count, Stage all (Unstage all) and the More menu,
//! then the rows. Port of `Views/ChangesView.axaml` and `ChangesView.axaml.cs`.
//!
//! A row (26 px): the file name, the muted folder, the Conflict tag or a submodule's tag, the row action on hover or
//! selection, the coloured status letter. Selection is the workflow's (`ChangesWorkflow::selection`): a click selects
//! one row, Ctrl (Cmd) toggles, Shift extends from the anchor, a right click selects an unselected row and opens the
//! shared context menu; the keys are `ChangesTab::on_key` (Shift+Up and Down, Ctrl+A, Space and Enter).
//!
//! Accessibility (C#'s names): each list is a list named "Unstaged files" or "Staged files" whose rows are options
//! named by `FileItem::accessible_name`; the row's button is named `stage_action_name` (a disabled one carries the
//! reason as its help text), the status letter by the status word. The selected row is the list's active descendant.

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    App, Context, Div, InteractiveElement as _, MouseButton, MouseDownEvent, ParentElement, Pixels, Point, Stateful,
    StatefulInteractiveElement as _, Styled, Window, div, point, prelude::*, px, uniform_list,
};
use sgd_workspace::commands::{changes_commands, history_commands, stash_commands};
use sgd_workspace::workflow::{ChangeSection, ChangeSelection, ChangesWorkflow, FileItem};

use super::{ChangesTab, SelectedPaths};
use crate::controls::a11y::{self, A11y, AccessibleExt as _};
use crate::controls::focus_stop;
use crate::controls::menu::{MenuChoice, MenuEntry, MenuItemSpec};
use crate::kit::{self, badge, ic, icon, icon_button, path_text, tip};
use crate::palette::Palette;
use crate::views::command::{BindCommand as _, command, execute};
use crate::views::rows::{Step, current_row_marks, selection_bar, status_letter};

pub(super) fn section_name(section: ChangeSection) -> &'static str {
    match section {
        ChangeSection::Unstaged => "Unstaged",
        ChangeSection::Staged => "Staged",
    }
}

fn probe_prefix(section: ChangeSection) -> &'static str {
    match section {
        ChangeSection::Unstaged => "unstaged",
        ChangeSection::Staged => "staged",
    }
}

impl ChangesTab {
    /// One section: its 28 px header and its virtualized list. `grow` is its share of the height (a `*` row of C#'s
    /// `Sections` grid).
    pub(super) fn render_section(
        &mut self,
        section: ChangeSection,
        grow: f32,
        min_height: f32,
        palette: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = *palette;
        let rows = self.changes.read(cx).list_of(section).clone();
        let count = rows.len();
        let handle = self.scroll_handle(section).clone();
        let focused = self.focus.is_focused(window);
        let (all_id, all_icon) = match section {
            ChangeSection::Unstaged => (changes_commands::STAGE_ALL, ic::PLUS),
            ChangeSection::Staged => (changes_commands::UNSTAGE_ALL, ic::MINUS),
        };
        let all = command(all_id, cx);
        let (more_tip, more_name) = match section {
            ChangeSection::Unstaged => ("More", "More Unstaged actions"),
            ChangeSection::Staged => ("Selection", "Staged selection"),
        };
        let name = probe_prefix(section);
        let sid = section as usize;
        let tab = cx.entity();
        let header = div()
            .flex_none()
            .h(px(28.))
            .mr(px(6.))
            .ml(px(12.))
            .when(section == ChangeSection::Unstaged, |d| d.mt(px(4.)))
            .flex()
            .flex_row()
            .items_center()
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(palette.text_muted)
                    .child(a11y::text(("section-title", sid), section_name(section))),
            )
            .child(div().ml(px(6.)).child(badge(count.to_string(), &palette)))
            .child(div().flex_1())
            .child(focus_stop(
                icon_button(
                    ("stage-all", sid),
                    all_icon,
                    14.,
                    22.,
                    if all.enabled { palette.text_muted } else { palette.text_disabled },
                    palette.row_hover,
                    palette.text,
                    4.,
                )
                .a11y({
                    let mut spec = A11y::button(all.label.clone()).disabled(!all.enabled).help(all.description.clone());
                    if let Some(gesture) = all.gesture.clone() {
                        spec = spec.shortcut(gesture);
                    }
                    spec
                })
                .bind_command(all_id, cx)
                .child(super::corner_probe(format!("all:{name}"))),
                &self.header_stops[sid * 2],
                all.enabled,
                move |window, cx| {
                    execute(all_id, window, cx);
                },
                window,
                cx,
            ))
            .child(
                // The probe comes first: an absolute child without insets sits where the flow would put it.
                div().relative().flex_none().child(super::corner_probe(format!("more:{name}"))).child(focus_stop(
                    icon_button(
                        ("more", sid),
                        ic::MORE,
                        14.,
                        22.,
                        palette.text_muted,
                        palette.row_hover,
                        palette.text,
                        4.,
                    )
                    .a11y(A11y::button(more_name).expanded(false))
                    .tooltip(tip(more_tip))
                    .on_click(cx.listener(move |this, _, window, cx| this.open_section_menu(section, window, cx))),
                    &self.header_stops[sid * 2 + 1],
                    true,
                    move |window, cx| {
                        tab.update(cx, |this, cx| this.open_section_menu(section, window, cx));
                    },
                    window,
                    cx,
                )),
            );
        let list = uniform_list(
            name,
            count,
            cx.processor(move |this: &mut ChangesTab, range: Range<usize>, window, cx| {
                let changes = this.changes.read(cx);
                let rows = changes.list_of(section).clone();
                let selection = changes.selection().clone();
                let palette = *Palette::get(cx);
                let list_focused = this.focus.is_focused(window);
                let keyboard = window.last_input_was_keyboard();
                let total = rows.len();
                range
                    .filter_map(|ix| {
                        let row = rows.get(ix)?;
                        let selected = selection.section() == section && selection.contains(row);
                        let primary = selected && selection.primary().is_some_and(|primary| Arc::ptr_eq(primary, row));
                        let hovered = this.hovered == Some((section, ix));
                        Some(file_row(
                            section,
                            ix,
                            total,
                            row,
                            RowState { selected, primary, hovered, list_focused, keyboard },
                            &palette,
                            cx,
                        ))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .size_full()
        .track_scroll(&handle);
        let bar = kit::scrollbar(&handle, &palette);
        let _ = focused;
        let mut container = div().flex().flex_col().min_h(px(min_height)).child(header).child(
            div()
                .id(("changes-list", sid))
                .a11y(A11y::list(
                    match section {
                        ChangeSection::Unstaged => "Unstaged files",
                        ChangeSection::Staged => "Staged files",
                    },
                    count,
                ))
                .relative()
                .flex_1()
                .min_h(px(0.))
                .overflow_hidden()
                .child(list)
                .children(bar),
        );
        container.style().flex_basis = Some(gpui::relative(0.).into());
        container.style().flex_grow = Some(grow);
        container
    }

    // ---------------------------------------------------------------------------------------------------------
    // Pointer: ChangesView.axaml.cs's selection rules (Avalonia's extended selection, plus the right click)

    /// A left click on a row. Plain: that row alone. Ctrl (Cmd): toggles it. Shift: the range from the anchor, which
    /// replaces the selection (with Ctrl: is added to it).
    pub(super) fn click_row(
        &mut self,
        section: ChangeSection,
        index: usize,
        modifiers: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let changes = self.changes.read(cx);
        let list = changes.list_of(section).clone();
        let Some(item) = list.get(index).cloned() else { return };
        let current = changes.selection().clone();
        let same_section = current.section() == section;
        let mut selected: Vec<Arc<FileItem>> = if same_section { current.items().to_vec() } else { Vec::new() };
        let toggle = secondary(&modifiers);
        let primary;
        if modifiers.shift {
            let anchor = self
                .anchor
                .as_ref()
                .filter(|anchor| anchor.staged == (section == ChangeSection::Staged))
                .and_then(|anchor| list.iter().position(|row| Arc::ptr_eq(row, anchor)))
                .or_else(|| current.primary().filter(|_| same_section).and_then(|p| position(&list, p)))
                .unwrap_or(index);
            let (from, to) = (anchor.min(index), anchor.max(index));
            if !toggle {
                selected.clear();
            }
            for row in &list[from..=to] {
                if !selected.iter().any(|existing| Arc::ptr_eq(existing, row)) {
                    selected.push(row.clone());
                }
            }
            primary = Some(item.clone());
        } else if toggle {
            self.anchor = Some(item.clone());
            if let Some(at) = selected.iter().position(|existing| Arc::ptr_eq(existing, &item)) {
                selected.remove(at);
                // Only removals happened: the primary stays when it is still selected, else the first selected row.
                primary = current
                    .primary()
                    .filter(|primary| same_section && selected.iter().any(|row| Arc::ptr_eq(row, primary)))
                    .cloned()
                    .or_else(|| selected.first().cloned());
            } else {
                selected.push(item.clone());
                primary = Some(item.clone());
            }
        } else {
            self.anchor = Some(item.clone());
            self.select_file(section, index, cx);
            return;
        }
        sort_by_list(&mut selected, &list);
        self.selection_shown.mark();
        self.changes
            .update(cx, |changes, cx| changes.set_selection(ChangeSelection::new(section, selected, primary), cx));
    }

    /// A right click: an unselected row is selected alone (a selected one keeps the selection), then the shared file
    /// menu opens at the pointer.
    pub(super) fn right_click(
        &mut self,
        section: ChangeSection,
        index: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let item = self.changes.read(cx).list_of(section).get(index).cloned();
        let Some(item) = item else { return };
        if !self.changes.read(cx).selection().contains(&item) {
            self.anchor = Some(item.clone());
            self.select_file(section, index, cx);
        }
        let entries = [
            MenuEntry::Command(changes_commands::STAGE_SELECTED),
            MenuEntry::Command(changes_commands::UNSTAGE_SELECTED),
            MenuEntry::Separator,
            MenuEntry::Command(history_commands::FILE_HISTORY),
            MenuEntry::Command(history_commands::BLAME),
            MenuEntry::Separator,
            MenuEntry::Command(history_commands::REVEAL_FILE),
            MenuEntry::Command(history_commands::OPEN_FILE_EXTERNALLY),
            MenuEntry::Command(history_commands::COPY_PATH),
            MenuEntry::Separator,
            MenuEntry::Command(changes_commands::DISCARD_SELECTED),
        ];
        // The menu reads what the commands offer: it opens once they have heard of the selection made above. Without
        // the wait, a row of the other list would get that list's verb, greyed out.
        cx.defer_in(window, move |this, window, cx| {
            this.menu.update(cx, |menu, cx| menu.open_at(position, &entries, window, cx));
            this.menu_for = Some(this.selected_paths(cx));
        });
        // The menu has the focus now: the window's own click-to-focus must not take it back.
        window.prevent_default();
    }

    fn selected_paths(&self, cx: &App) -> SelectedPaths {
        let selection = self.changes.read(cx).selection();
        (selection.section(), selection.items().iter().map(|item| item.path.clone()).collect())
    }

    /// The file menu acts on the selection: when that is no longer what it was opened for (a refresh took the file
    /// away, say), the menu closes rather than act on other files.
    pub(super) fn close_the_menu_of_another_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(opened_for) = &self.menu_for else { return };
        if !self.menu.read(cx).is_open() {
            self.menu_for = None;
        } else if *opened_for != self.selected_paths(cx) {
            self.menu_for = None;
            cx.defer_in(window, |this, window, cx| this.menu.update(cx, |menu, cx| menu.close(window, cx)));
        }
    }

    /// The menu key and Shift+F10 while the lists have focus (C#: Avalonia opens the focused control's
    /// `ContextFlyout`): the file menu opens by the row the comparison shows; in the stash pane, by the open stash's
    /// selected file. False when there is no such row on screen.
    pub fn open_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.stash_pane.read(cx).is_shown(cx) {
            return self.stash_pane.update(cx, |pane, cx| pane.open_context_menu(window, cx));
        }
        if self.submodules_pane.read(cx).is_shown(cx) {
            return false;
        }
        let changes = self.changes.read(cx);
        let section = changes.selection().section();
        let Some(index) = changes.selected().and_then(|selected| position(changes.list_of(section), selected)) else {
            return false;
        };
        let Some(bounds) = crate::views::probe::UiBounds::of(cx).get(&format!("{}:{index}", probe_prefix(section)))
        else {
            return false;
        };
        self.right_click(section, index, point(bounds.left() + px(48.), bounds.center().y), window, cx);
        true
    }

    /// The More (or Selection) menu of a section header.
    pub(super) fn open_section_menu(&mut self, section: ChangeSection, window: &mut Window, cx: &mut Context<Self>) {
        self.menu_for = None;
        let Some(target) = crate::views::probe::UiBounds::of(cx).get(&format!("more:{}", probe_prefix(section))) else {
            return;
        };
        let changes = self.changes.clone();
        let list = changes.read(cx).list_of(section).clone();
        let selection = changes.read(cx).selection().clone();
        type Act = fn(&mut ChangesWorkflow, ChangeSection, &mut Context<ChangesWorkflow>);
        let action = |id: &'static str, enabled: bool, run: Act| {
            let view = command(id, cx);
            let changes = changes.clone();
            MenuChoice::Item(MenuItemSpec {
                id: view.id,
                label: view.label,
                detail: None,
                gesture: None,
                tooltip: view.description,
                enabled,
                checked: None,
                run: std::rc::Rc::new(move |_, cx| {
                    changes.update(cx, |changes, cx| run(changes, section, cx));
                }),
            })
        };
        let mut entries = vec![
            action(
                changes_commands::SELECT_ALL,
                ChangeSelection::can_select_all(section, &list, &selection),
                |changes, section, cx| changes.select_all(section, cx),
            ),
            action(
                changes_commands::CLEAR_SELECTION,
                ChangeSelection::can_clear(section, &selection),
                |changes, section, cx| changes.clear_selection(section, cx),
            ),
            action(changes_commands::INVERT_SELECTION, !list.is_empty(), |changes, section, cx| {
                changes.invert_selection(section, cx)
            }),
        ];
        if section == ChangeSection::Unstaged {
            entries.push(MenuChoice::Separator);
            entries.push(MenuChoice::Command(stash_commands::STASH));
        }
        // (for the selection in this list)
        if selection.section() == section && !selection.is_empty() {
            entries.push(MenuChoice::Separator);
            entries.push(MenuChoice::Command(changes_commands::DISCARD_SELECTED));
        }
        // C#: `BottomEdgeAlignedRight`.
        let position = point(target.right(), target.bottom() + px(2.));
        self.menu.update(cx, |menu, cx| menu.open_custom(position, gpui::Anchor::TopRight, &entries, window, cx));
    }

    // ---------------------------------------------------------------------------------------------------------
    // Keyboard: the list keys of ChangesView.axaml.cs, on the window's focus handle (the lists have focus)

    /// A key pressed while the lists have focus (the window's key handler forwards it). Returns true when it was one
    /// of the lists' keys: Shift+Up and Shift+Down extend the selection from the anchor, Ctrl+A selects the section,
    /// Space and Enter stage or unstage the selection (or say why nothing can be staged).
    pub fn on_key(&mut self, keystroke: &gpui::Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // While the stash pane or the Submodules list replace the lists, the lists' keys are not theirs to take.
        if self.lists_covered(cx) {
            return false;
        }
        let modifiers = &keystroke.modifiers;
        match keystroke.key.as_str() {
            "down" | "up" if modifiers.shift && !secondary(modifiers) && !modifiers.alt => {
                self.extend_selection(Step::Rows(if keystroke.key == "down" { 1 } else { -1 }), cx);
                true
            }
            "a" if secondary(modifiers) && !modifiers.shift && !modifiers.alt => {
                let changes = self.changes.read(cx);
                let section = if changes.selection().is_empty() {
                    if changes.has_unstaged() { ChangeSection::Unstaged } else { ChangeSection::Staged }
                } else {
                    changes.selection().section()
                };
                self.selection_shown.mark();
                self.changes.update(cx, |changes, cx| changes.select_all(section, cx));
                true
            }
            "space" | "enter" if !modifiers.modified() => self.activate_selection(window, cx),
            "delete" if !modifiers.modified() => self.ask_to_discard(window, cx),
            // (a Mac keyboard's delete key is Backspace, and Cmd with it moves files to the bin)
            "backspace" if cfg!(target_os = "macos") && secondary(modifiers) && !modifiers.shift && !modifiers.alt => {
                self.ask_to_discard(window, cx)
            }
            _ => false,
        }
    }

    /// The list keys with Shift: the range from the anchor to the row that the step leads to from the primary.
    pub fn extend_selection(&mut self, step: Step, cx: &mut Context<Self>) {
        let changes = self.changes.read(cx);
        let selection = changes.selection().clone();
        let Some(primary) = selection.primary().cloned() else {
            self.move_selection(step, cx);
            return;
        };
        let section = selection.section();
        let list = changes.list_of(section).clone();
        let Some(cursor) = position(&list, &primary) else { return };
        let anchor = self
            .anchor
            .as_ref()
            .filter(|anchor| anchor.staged == (section == ChangeSection::Staged))
            .and_then(|anchor| position(&list, anchor))
            .unwrap_or(cursor);
        let Some(target) = step.from(Some(cursor), list.len(), self.scroll_handle(section)) else { return };
        let (from, to) = (anchor.min(target), anchor.max(target));
        let items = list[from..=to].to_vec();
        self.anchor = Some(list[anchor].clone());
        self.selection_shown.mark();
        let next = ChangeSelection::new(section, items, Some(list[target].clone()));
        self.changes.update(cx, |changes, cx| changes.set_selection(next, cx));
        self.scroll_handle(section).scroll_to_item(target, gpui::ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Space or Enter on the selected row: stage or unstage the selection, or, for a submodule changed only inside,
    /// say in the status row that there is nothing to stage.
    fn activate_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let changes = self.changes.read(cx);
        let selection = changes.selection().clone();
        let Some(item) = selection.primary().cloned() else { return false };
        if !item.staged && !item.can_stage() && selection.items().iter().all(|selected| !selected.can_stage()) {
            let actions = self.shell.read(cx).changes_actions().clone();
            actions.update(cx, |actions, cx| actions.explain_nothing_to_stage(&item, cx));
            return true;
        }
        let id = if item.staged { changes_commands::UNSTAGE_SELECTED } else { changes_commands::STAGE_SELECTED };
        crate::views::command::execute(id, window, cx);
        true
    }

    /// The Delete key: "Delete file…" or "Discard changes…" for the selection (a question comes first).
    fn ask_to_discard(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.changes.read(cx).selection().is_empty() {
            return false;
        }
        crate::views::command::execute(changes_commands::DISCARD_SELECTED, window, cx);
        true
    }

    /// The row's own stage or unstage button: acts on that row, not on the selection.
    fn row_action(&mut self, section: ChangeSection, index: usize, cx: &mut Context<Self>) {
        let Some(item) = self.changes.read(cx).list_of(section).get(index).cloned() else { return };
        let actions = self.shell.read(cx).changes_actions().clone();
        actions.update(cx, |actions, cx| {
            if item.staged { actions.unstage(&[item], cx) } else { actions.stage(&[item], cx) }.detach()
        });
    }
}

/// The Primary modifier: Cmd on macOS, Ctrl elsewhere (Avalonia's toggle modifier).
fn secondary(modifiers: &gpui::Modifiers) -> bool {
    if cfg!(target_os = "macos") { modifiers.platform } else { modifiers.control }
}

fn position(list: &[Arc<FileItem>], item: &Arc<FileItem>) -> Option<usize> {
    list.iter().position(|row| Arc::ptr_eq(row, item))
}

fn sort_by_list(selected: &mut [Arc<FileItem>], list: &[Arc<FileItem>]) {
    selected.sort_by_key(|item| position(list, item).unwrap_or(usize::MAX));
}

struct RowState {
    selected: bool,
    /// The row the comparison shows (the list's active descendant).
    primary: bool,
    /// The pointer is over the row: its action shows (C#: `:pointerover`).
    hovered: bool,
    /// The lists hold the window's focus: selected rows are tinted, otherwise they keep the bar only.
    list_focused: bool,
    keyboard: bool,
}

/// A Changes row (`ChangesView.axaml`, 26 px): file name, muted folder, the tag, the row action on hover or selection,
/// the coloured status letter.
fn file_row(
    section: ChangeSection,
    ix: usize,
    total: usize,
    row: &Arc<FileItem>,
    state: RowState,
    palette: &Palette,
    cx: &mut Context<ChangesTab>,
) -> Stateful<Div> {
    let palette = *palette;
    let hover = palette.row_hover;
    let RowState { selected, primary, hovered, list_focused, keyboard } = state;
    let prefix = probe_prefix(section);
    let (action_icon, action_command) =
        if row.staged { (ic::MINUS, changes_commands::UNSTAGE_FILE) } else { (ic::PLUS, changes_commands::STAGE_FILE) };
    let said = command(action_command, cx);
    let can_stage = row.can_stage() && said.enabled;
    // A file that cannot be staged says why; so does the command while a write runs.
    let reason =
        (!can_stage).then(|| if row.can_stage() { said.tooltip.to_string() } else { row.stage_blocked_reason() });
    let tip_text = reason.clone().unwrap_or_else(|| said.description.to_string());
    let action_name = row.stage_action_name();
    let mut action = div()
        .id(("row-action", ix))
        .a11y({
            let spec = A11y::button(action_name).disabled(!can_stage);
            match &reason {
                Some(reason) => spec.help(reason.clone()),
                None => spec,
            }
        })
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .size(px(22.))
        .rounded(px(4.))
        .group("row-action")
        .tooltip(tip(tip_text))
        .child(icon(action_icon, 14., if can_stage { palette.text_muted } else { palette.text_disabled }));
    if can_stage {
        let selected_hover = palette.row_selected_inactive;
        action = action
            .cursor_pointer()
            .hover(move |s| s.bg(selected_hover))
            // The button is not part of the row's selection: its press does not select the row.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.row_action(section, ix, cx);
            }));
    } else {
        action = action.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    }
    // C#: the row-actions button is `IsVisible` only on hover, focus or selection, so its room appears with it. The
    // choice is made here, from the hovered row the tab keeps: a style that changes `display` on hover would be
    // laid out one way and painted another.
    let action = (selected || hovered).then(|| div().ml(px(4.)).flex().flex_none().child(action));
    let conflict_tag = (row.is_conflict() && !row.staged).then(|| {
        div()
            .ml(px(6.))
            .flex()
            .items_center()
            .flex_none()
            .h(px(16.))
            .px(px(5.))
            .rounded(px(4.))
            .border_1()
            .border_color(palette.status_conflict)
            .text_size(px(10.5))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(palette.status_conflict)
            .relative()
            .child(kit::probe(format!("conflict-tag:{ix}")))
            .child("Conflict")
    });
    div()
        .id((if section == ChangeSection::Unstaged { "unstaged-row" } else { "staged-row" }, ix))
        .group("file-row")
        .a11y(A11y::option(row.accessible_name(), ix, total, selected))
        .when(primary, |d| d.aria_active_descendant())
        .w_full()
        .h(px(26.))
        .py(px(1.))
        .px(px(4.))
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                this.click_row(section, ix, event.modifiers, window, cx)
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                this.right_click(section, ix, event.position, window, cx)
            }),
        )
        .on_hover(cx.listener(move |this, hover: &bool, _, cx| {
            let here = Some((section, ix));
            if *hover && this.hovered != here {
                this.hovered = here;
                cx.notify();
            } else if !*hover && this.hovered == here {
                this.hovered = None;
                cx.notify();
            }
        }))
        .tooltip(tip(row.tooltip.clone()))
        .child(kit::probe(format!("{prefix}:{ix}")))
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
                .when(selected, |d| {
                    d.bg(if list_focused { palette.row_selected } else { palette.row_selected_inactive })
                })
                .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                .when(selected, |d| d.child(selection_bar(&palette)))
                .when(selected && primary, |d| d.children(current_row_marks(list_focused && keyboard, &palette)))
                .child(path_text(row.name.clone(), row.directory.clone(), palette.text, palette.text_muted))
                .children(conflict_tag)
                .when_some(row.submodule_tag.clone(), |d, tag| d.child(div().ml(px(6.)).child(kit::tag(tag, &palette))))
                .children(action)
                .child(
                    status_letter(row, &palette)
                        .id(("status", ix))
                        .a11y(A11y::text(row.status_word.clone()))
                        .tooltip(tip(row.status_word.clone()))
                        .ml(px(4.))
                        .mr(px(2.)),
                ),
        )
}
