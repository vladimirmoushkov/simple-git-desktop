//! The stash pane: the list of stashes and one stash with its files, in place of the Changes lists inside the Changes
//! tab (the stash's file shows in the comparison column, `Workspace`'s third `ComparisonPane`).
//!
//! Port of `Views/StashView.axaml(.cs)` over `StashWorkflow`: the list page (Back, "Stashes", the count, "Stash
//! changes", the 44 px rows: the message, then the branch and the relative date) and the detail page (Back, the title,
//! the branch, the relative date and the stash's name, Apply, Delete, the menu with "Apply and delete", the summary
//! and the read-only file rows with their context menu). Arrows move in the list, Enter or a press opens a stash, Esc,
//! Backspace or Alt+Left go back one level; the window forwards those keys (`ChangesTab::handle_key`), because the
//! window's root owns the keyboard focus of the lists (docs/RUST.md, "Focus and keys").

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ParentElement, Pixels, Point, Render, Stateful, Styled, Subscription, UniformListScrollHandle, Window, div, point,
    prelude::*, px, uniform_list,
};
use sgd_workspace::commands::{history_commands, stash_commands};
use sgd_workspace::workflow::{FileItem, StashItem, StashPage, StashWorkflow};

use crate::assets::MONO_FONT;
use crate::controls::a11y::{self, A11y, AccessibleExt as _};
use crate::controls::{ButtonKind, CommandMenu, MenuEntry, focus_stop};
use crate::kit::{self, badge, hline, ic, icon, icon_button_named, middle_text, path_text, tip};
use crate::palette::Palette;
use crate::views::command;
use crate::views::redraw_on;
use crate::views::rows::{keyboard_in, state_message, state_overlay, status_letter};
use crate::views::sidebar_pane::{MenuHandle, back_button, command_button, command_icon_button, list_row, probed};

/// An entity embedded uncached in `ChangesTab` (its probes belong to that area, see `views::probe`).
pub struct StashPane {
    stashes: Entity<StashWorkflow>,
    list_scroll: UniformListScrollHandle,
    files_scroll: UniformListScrollHandle,
    /// The "More stash actions" menu under the button.
    more: MenuHandle,
    /// The file rows' context menu, at the pointer.
    file_menu: Entity<CommandMenu>,
    /// The window's focus handle of the lists (the sidebar column's): the menu returns there.
    focus: FocusHandle,
    /// The buttons of the two pages, each a tab stop.
    stops: Stops,
    _subscriptions: Vec<Subscription>,
}

impl StashPane {
    pub fn new(stashes: Entity<StashWorkflow>, focus: FocusHandle, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![redraw_on(&stashes, cx)];
        let files_state = stashes.read(cx).files_state().clone();
        subscriptions.push(redraw_on(&files_state, cx));
        // The buttons read the commands' state (Apply is disabled while another write runs).
        if let Some(registry) = command::registry(cx) {
            subscriptions.push(redraw_on(&registry, cx));
        }
        let (more, subscription) = MenuHandle::new("More stash actions", cx);
        subscriptions.push(subscription);
        let file_menu = cx.new(|cx| CommandMenu::new("File actions", cx));
        StashPane {
            stashes,
            list_scroll: UniformListScrollHandle::new(),
            files_scroll: UniformListScrollHandle::new(),
            more,
            file_menu,
            focus,
            stops: Stops::new(cx),
            _subscriptions: subscriptions,
        }
    }

    /// The pane replaces the Changes lists (C#: `StashWorkflow.IsOpen`).
    pub fn is_shown(&self, cx: &App) -> bool {
        self.stashes.read(cx).is_open()
    }

    // ---------------------------------------------------------------------------------------------------------
    // Input (forwarded by the window)

    /// Up and down: the next or previous stash in the list, or file in the open stash.
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let workflow = self.stashes.read(cx);
        match workflow.page() {
            StashPage::List => {
                let items = workflow.items();
                if items.is_empty() {
                    return;
                }
                let current = workflow.list_selection().and_then(|s| items.iter().position(|i| Arc::ptr_eq(i, s)));
                let next = step(current, delta, items.len());
                let item = items[next].clone();
                self.list_scroll.scroll_to_item(next, gpui::ScrollStrategy::Nearest);
                self.stashes.update(cx, |stashes, cx| stashes.set_list_selection(Some(item), cx));
            }
            StashPage::Detail => {
                let files = workflow.files();
                if files.is_empty() {
                    return;
                }
                let current = workflow.selected_file().and_then(|s| files.iter().position(|f| Arc::ptr_eq(f, s)));
                let next = step(current, delta, files.len());
                let file = files[next].clone();
                self.files_scroll.scroll_to_item(next, gpui::ScrollStrategy::Nearest);
                self.stashes.update(cx, |stashes, cx| stashes.select_file(Some(file), cx));
            }
            StashPage::None => {}
        }
        cx.notify();
    }

    /// The list stands after this button in the Tab order: the header's last one.
    pub fn list_anchor(&self, cx: &App) -> FocusHandle {
        match self.stashes.read(cx).page() {
            StashPage::Detail => self.stops.more.clone(),
            _ => self.stops.stash.clone(),
        }
    }

    /// The "More" button's menu, opened or closed.
    fn toggle_more(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.more.toggle("stash:more", false, &[MenuEntry::Command(stash_commands::APPLY_AND_DELETE)], window, cx)
    }

    /// Esc, Backspace or Alt+Left go back one level; Enter opens the highlighted stash. False when the key is not the
    /// pane's.
    pub fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let (key, modifiers) = (event.keystroke.key.as_str(), event.keystroke.modifiers);
        let none = !modifiers.control && !modifiers.alt && !modifiers.shift && !modifiers.platform;
        // An open menu has the keyboard (its own Esc, arrows and Enter).
        if self.more.is_open(cx) || self.file_menu.read(cx).is_open() {
            return false;
        }
        let back = match key {
            "escape" | "backspace" => none,
            "left" => modifiers.alt && !modifiers.control && !modifiers.platform && !modifiers.shift,
            _ => false,
        };
        if back {
            self.stashes.update(cx, |stashes, cx| stashes.back(cx));
            return true;
        }
        if key == "enter" && none && self.stashes.read(cx).page() == StashPage::List {
            let selected = self.stashes.read(cx).list_selection().cloned();
            if let Some(item) = selected {
                self.stashes.update(cx, |stashes, cx| stashes.open_stash(&item, cx));
                return true;
            }
        }
        false
    }

    fn open(&mut self, index: usize, cx: &mut Context<Self>) {
        let item = self.stashes.read(cx).items().get(index).cloned();
        if let Some(item) = item {
            self.stashes.update(cx, |stashes, cx| stashes.open_stash(&item, cx));
        }
    }

    /// Selects file `index` of the open stash and opens its menu at `position`.
    fn file_menu_at(&mut self, index: usize, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.select_file(index, cx);
        let entries = [
            MenuEntry::Command(history_commands::REVEAL_FILE),
            MenuEntry::Command(history_commands::OPEN_TERMINAL_HERE),
            MenuEntry::Command(history_commands::COPY_PATH),
        ];
        self.file_menu.update(cx, |menu, cx| menu.open_at(position, &entries, window, cx));
        window.prevent_default();
    }

    /// The menu key and Shift+F10 on a stash's file list: the menu opens by the selected file. False when not there.
    pub fn open_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let workflow = self.stashes.read(cx);
        if workflow.page() != StashPage::Detail {
            return false;
        }
        let Some(index) =
            workflow.selected_file().and_then(|file| workflow.files().iter().position(|f| Arc::ptr_eq(f, file)))
        else {
            return false;
        };
        let Some(bounds) = crate::views::probe::UiBounds::of(cx).get(&format!("stash-file:{index}")) else {
            return false;
        };
        self.file_menu_at(index, point(bounds.left() + px(48.), bounds.center().y), window, cx);
        true
    }

    fn select_file(&mut self, index: usize, cx: &mut Context<Self>) {
        let file = self.stashes.read(cx).files().get(index).cloned();
        if let Some(file) = file {
            self.stashes.update(cx, |stashes, cx| stashes.select_file(Some(file), cx));
        }
    }

    // ---------------------------------------------------------------------------------------------------------
    // The list page

    fn list_page(&mut self, palette: &Palette, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let palette = *palette;
        let count = self.stashes.read(cx).count();
        let back = {
            let stashes = self.stashes.clone();
            let go = move |cx: &mut App| stashes.update(cx, |stashes, cx| stashes.back(cx));
            let by_key = go.clone();
            let button = back_button("stash-back", "Back to Changes", &palette, move |_, cx| go(cx));
            focus_stop(button, &self.stops.back, true, move |_, cx| by_key(cx), window, cx)
        };
        let header = div()
            .flex_none()
            .h(px(36.))
            .mx(px(6.))
            .flex()
            .flex_row()
            .items_center()
            .child(back)
            .child(
                div()
                    .ml(px(8.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(a11y::text(a11y::text_id("stash-pane-title", "Stashes"), "Stashes")),
            )
            .child(div().ml(px(6.)).child(badge(count.to_string(), &palette)))
            .child(div().flex_1())
            .child(focus_stop(
                command_icon_button("stash-changes", stash_commands::STASH, ic::PLUS, &palette, cx),
                &self.stops.stash,
                command::command(stash_commands::STASH, cx).enabled,
                |window, cx| {
                    command::execute(stash_commands::STASH, window, cx);
                },
                window,
                cx,
            ));
        let list = uniform_list(
            "stash-rows",
            count,
            cx.processor(move |this: &mut StashPane, range: Range<usize>, window, cx| {
                let palette = *Palette::get(cx);
                let framed = keyboard_in(&this.focus, window);
                let workflow = this.stashes.read(cx);
                let (items, selection) = (workflow.items().to_vec(), workflow.list_selection().cloned());
                range
                    .filter_map(|ix| {
                        let item = items.get(ix)?;
                        let selected = selection.as_ref().is_some_and(|s| Arc::ptr_eq(s, item));
                        Some(stash_item_row(ix, items.len(), item, (selected, framed), &palette, cx))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .size_full()
        .track_scroll(&self.list_scroll);
        let bar = kit::scrollbar(&self.list_scroll, &palette);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(hline(palette.line))
            .child(
                div()
                    .id("stash-list")
                    .a11y(A11y::list("Stashes", count))
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .child(list)
                    .children(bar),
            )
            .into_any_element()
    }

    // ---------------------------------------------------------------------------------------------------------
    // The detail page

    fn detail_page(&mut self, palette: &Palette, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let palette = *palette;
        let workflow = self.stashes.read(cx);
        let shown = workflow.shown().cloned();
        let summary = workflow.files_summary();
        let file_count = workflow.files().len();
        let files_state = state_message(workflow.files_state(), cx);
        let back = {
            let stashes = self.stashes.clone();
            let go = move |cx: &mut App| stashes.update(cx, |stashes, cx| stashes.back(cx));
            let by_key = go.clone();
            let button = back_button("stash-detail-back", "Back to stashes", &palette, move |_, cx| go(cx));
            focus_stop(button, &self.stops.detail_back, true, move |_, cx| by_key(cx), window, cx)
        };
        let accent_or_muted = |current: bool| if current { palette.accent } else { palette.text_muted };
        let title_block = div().flex_1().min_w(px(0.)).ml(px(8.)).flex().flex_col().gap(px(2.)).when_some(
            shown.clone(),
            |d, shown| {
                d.child(
                    div()
                        .id("stash-detail-title")
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .min_w(px(0.))
                        .truncate()
                        .tooltip(tip(shown.tooltip.clone()))
                        .child(shown.title.clone()),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .min_w(px(0.))
                        .text_size(px(11.))
                        .text_color(palette.text_muted)
                        .child(
                            // The branch gives way first when the line is too long.
                            div()
                                .min_w(px(0.))
                                .max_w(px(180.))
                                .truncate()
                                .text_color(accent_or_muted(shown.is_current_branch))
                                .child(shown.branch_text.clone()),
                        )
                        .child(div().flex_none().child("  ·  "))
                        .child(div().flex_none().child(shown.relative_date.clone()))
                        .child(div().flex_none().child("  ·  "))
                        .child(div().flex_none().font_family(MONO_FONT).child(shown.name())),
                )
            },
        );
        let header = div()
            .flex_none()
            .h(px(48.))
            .ml(px(6.))
            .mr(px(12.))
            .flex()
            .flex_row()
            .items_center()
            .child(back)
            .child(title_block);
        let apply = probed(
            "stash:apply",
            command_button("stash-apply", stash_commands::APPLY, "Apply", ButtonKind::Primary, cx)
                .focus(&self.stops.apply)
                .min_width(80.),
        );
        let delete_command = command::command(stash_commands::DELETE, cx);
        let delete_fg = if delete_command.enabled { palette.text } else { palette.text_disabled };
        let delete = probed(
            "stash:delete",
            command_button("stash-delete", stash_commands::DELETE, "Delete", ButtonKind::Quiet, cx)
                .focus(&self.stops.delete)
                .content(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(icon(ic::TRASH, 14., delete_fg))
                        .child(div().child("Delete")),
                ),
        );
        let more = self.more_button(&palette, window, cx);
        let actions = div()
            .flex_none()
            .h(px(40.))
            .ml(px(12.))
            .mr(px(8.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .child(apply)
            .child(delete)
            .child(more);
        let section = div().flex_none().h(px(28.)).ml(px(12.)).mr(px(6.)).mt(px(4.)).flex().items_center().child(
            div()
                .text_size(px(12.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(palette.text_muted)
                .child(a11y::text(a11y::text_id("stash-files-summary", &summary), summary.clone())),
        );
        let list = uniform_list(
            "stash-file-rows",
            file_count,
            cx.processor(move |this: &mut StashPane, range: Range<usize>, window, cx| {
                let palette = *Palette::get(cx);
                let framed = keyboard_in(&this.focus, window);
                let workflow = this.stashes.read(cx);
                let (files, selection) = (workflow.files().to_vec(), workflow.selected_file().cloned());
                range
                    .filter_map(|ix| {
                        let file = files.get(ix)?;
                        let selected = selection.as_ref().is_some_and(|s| Arc::ptr_eq(s, file));
                        Some(stash_file_row(ix, files.len(), file, (selected, framed), &palette, cx))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .size_full()
        .track_scroll(&self.files_scroll);
        let bar = kit::scrollbar(&self.files_scroll, &palette);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(hline(palette.line))
            .child(actions)
            .child(hline(palette.line))
            .child(section)
            .child(
                div()
                    .id("stash-files")
                    .a11y(A11y::list("Files in this stash", file_count))
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .child(list)
                    .children(bar)
                    .children(files_state.map(|text| state_overlay(text, &palette)))
                    .child(self.file_menu.clone()),
            )
            .into_any_element()
    }

    /// The "More stash actions" button with its menu ("Apply and delete").
    fn more_button(&mut self, palette: &Palette, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = *palette;
        let more = self.more.menu.clone();
        let button = icon_button_named(
            "stash-more",
            "More stash actions",
            ic::MORE,
            15.,
            28.,
            palette.text_muted,
            palette.row_hover,
            palette.text,
            6.,
        )
        .on_click(cx.listener(|this, _, window, cx| this.toggle_more(window, cx)))
        .child(kit::probe("stash:more"));
        let pane = cx.entity();
        let by_key = move |window: &mut Window, cx: &mut App| pane.update(cx, |this, cx| this.toggle_more(window, cx));
        let button = focus_stop(button, &self.stops.more, true, by_key, window, cx);
        div().relative().child(button).child(more)
    }
}

/// The focus handles of the pane's buttons.
struct Stops {
    back: FocusHandle,
    stash: FocusHandle,
    detail_back: FocusHandle,
    apply: FocusHandle,
    delete: FocusHandle,
    more: FocusHandle,
}

impl Stops {
    fn new(cx: &mut App) -> Stops {
        let stop = || cx.focus_handle().tab_stop(true);
        Stops { back: stop(), stash: stop(), detail_back: stop(), apply: stop(), delete: stop(), more: stop() }
    }
}

/// The row after `current` moved by `delta`, kept inside the list (nothing selected: the first).
fn step(current: Option<usize>, delta: isize, count: usize) -> usize {
    match current {
        Some(i) => (i as isize + delta).clamp(0, count as isize - 1) as usize,
        None => 0,
    }
}

/// A stash row, 44 px like a commit row: the message, then the branch it was made on and when.
fn stash_item_row(
    ix: usize,
    count: usize,
    item: &Arc<StashItem>,
    (selected, framed): (bool, bool),
    palette: &Palette,
    cx: &mut Context<StashPane>,
) -> Stateful<gpui::Div> {
    let palette = *palette;
    let branch_color = if item.is_current_branch { palette.accent } else { palette.text_muted };
    let content = div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(div().min_w(px(0.)).truncate().child(item.title.clone()))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .min_w(px(0.))
                .text_size(px(11.))
                .text_color(palette.text_muted)
                .child(div().mr(px(4.)).child(icon(ic::BRANCH, 12., branch_color)))
                .child(
                    div()
                        .flex_none()
                        .max_w(px(200.))
                        .truncate()
                        .whitespace_nowrap()
                        .text_color(branch_color)
                        .child(item.branch_text.clone()),
                )
                .child(div().flex_none().child("  ·  "))
                .child(div().flex_none().child(item.relative_date.clone())),
        );
    list_row(("stash-item", ix), format!("stash:{ix}"), 46., 6., (selected, framed), &palette, content)
        .a11y(A11y::option(item.accessible_name(), ix, count, selected).help(item.absolute_date.clone()))
        // The sidebar's handle keeps the focus: the highlighted stash is the list's active descendant.
        .when(selected, |d| d.aria_active_descendant())
        .tooltip(tip(item.tooltip.clone()))
        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _: &MouseDownEvent, _, cx| this.open(ix, cx)))
}

/// A file row of the open stash, 26 px like a Changes row, read-only: the file name, the muted directory (a rename
/// as "old → new") and the coloured status letter.
fn stash_file_row(
    ix: usize,
    count: usize,
    file: &Arc<FileItem>,
    (selected, framed): (bool, bool),
    palette: &Palette,
    cx: &mut Context<StashPane>,
) -> Stateful<gpui::Div> {
    let palette = *palette;
    let name = if file.has_old_path() {
        div().flex_1().min_w(px(0.)).flex().child(middle_text(file.rename_text(), palette.text)).into_any_element()
    } else {
        path_text(file.name.clone(), file.directory.clone(), palette.text, palette.text_muted).into_any_element()
    };
    let letter = status_letter(file, &palette)
        .id(("stash-file-letter", ix))
        .ml(px(4.))
        .mr(px(2.))
        .tooltip(tip(file.status_word.clone()));
    list_row(
        ("stash-file", ix),
        format!("stash-file:{ix}"),
        26.,
        4.,
        (selected, framed),
        &palette,
        div().flex().flex_1().min_w(px(0.)).items_center().child(name).child(letter),
    )
    .a11y(A11y::option(file.accessible_name(), ix, count, selected))
    .when(selected, |d| d.aria_active_descendant())
    .tooltip(tip(file.tooltip.clone()))
    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _: &MouseDownEvent, _, cx| this.select_file(ix, cx)))
    // The menu opens on the press (C#: `ContextFlyout`); the press hands the lists' handle the focus first and keeps
    // the window's click-to-focus from taking it from the menu.
    .on_mouse_down(
        MouseButton::Right,
        cx.listener(move |this, event: &MouseDownEvent, window, cx| this.file_menu_at(ix, event.position, window, cx)),
    )
}

impl Render for StashPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let page = self.stashes.read(cx).page();
        match page {
            StashPage::List => self.list_page(&palette, window, cx),
            StashPage::Detail => self.detail_page(&palette, window, cx),
            StashPage::None => div().into_any_element(),
        }
    }
}
