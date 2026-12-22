//! The Submodules list in place of the Changes lists inside the Changes tab.
//!
//! Port of `Views/SubmodulesView.axaml(.cs)` over `SubmodulesWorkflow`: Back, "Submodules", the count, "Update all"
//! and the menu (Add, Initialize all, Sync URL, Remove), then one 44 px row per submodule: its path, a state tag (amber
//! when it needs attention, the accent when not initialized) and under it the branch or "detached", the checked-out
//! commit and the recorded one, with a link-like Initialize on an uninitialized row. Arrows move (the detail in the
//! comparison column follows), Enter or a double press opens the submodule (Initialize for one that is not
//! initialized), Esc, Backspace or Alt+Left go back to Changes. The window forwards the keys
//! (`ChangesTab::handle_key`).

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ParentElement, Render, Stateful, Styled, Subscription, UniformListScrollHandle, Window, div, prelude::*, px,
    uniform_list,
};
use sgd_workspace::commands::submodule_commands;
use sgd_workspace::workflow::{SubmoduleActions, SubmoduleItem, SubmoduleStateKind, SubmodulesWorkflow};

use crate::controls::a11y::{self, A11y, AccessibleExt as _};
use crate::controls::{ButtonKind, MenuEntry, focus_stop};
use crate::kit::{self, badge, hline, ic, icon_button_named, path_text, tip};
use crate::palette::Palette;
use crate::views::command;
use crate::views::redraw_on;
use crate::views::rows::keyboard_in;
use crate::views::sidebar_pane::{MenuHandle, back_button, command_button, list_row, probed};

/// An entity embedded uncached in `ChangesTab` (its probes belong to that area, see `views::probe`).
pub struct SubmodulesPane {
    list: Entity<SubmodulesWorkflow>,
    /// Runs Open and Initialize for a row (the commands act on the row the detail shows).
    actions: Entity<SubmoduleActions>,
    scroll: UniformListScrollHandle,
    more: MenuHandle,
    /// The window's focus handle of the lists (the sidebar column's).
    focus: FocusHandle,
    /// The header's buttons, each a tab stop: Back, Update all, More.
    stops: [FocusHandle; 3],
    _subscriptions: Vec<Subscription>,
}

impl SubmodulesPane {
    pub fn new(
        list: Entity<SubmodulesWorkflow>,
        actions: Entity<SubmoduleActions>,
        focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = vec![redraw_on(&list, cx)];
        // The buttons read the commands' state ("Update all" while another write runs).
        if let Some(registry) = command::registry(cx) {
            subscriptions.push(redraw_on(&registry, cx));
        }
        subscriptions.push(redraw_on(&actions, cx));
        let (more, subscription) = MenuHandle::new("More submodule actions", cx);
        subscriptions.push(subscription);
        SubmodulesPane {
            list,
            actions,
            scroll: UniformListScrollHandle::new(),
            more,
            focus,
            stops: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            _subscriptions: subscriptions,
        }
    }

    /// The pane replaces the Changes lists (C#: `SubmodulesWorkflow.IsOpen`).
    pub fn is_shown(&self, cx: &App) -> bool {
        self.list.read(cx).is_open()
    }

    /// The list stands after this button in the Tab order: the header's last one.
    pub fn list_anchor(&self) -> FocusHandle {
        self.stops[2].clone()
    }

    /// The "More" button's menu, opened or closed.
    fn toggle_more(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries = [
            MenuEntry::Command(submodule_commands::ADD),
            MenuEntry::Command(submodule_commands::INITIALIZE_ALL),
            MenuEntry::Separator,
            MenuEntry::Command(submodule_commands::SYNC_URL),
            MenuEntry::Command(submodule_commands::REMOVE),
        ];
        self.more.toggle("submodules:more", true, &entries, window, cx)
    }

    // ---------------------------------------------------------------------------------------------------------
    // Input (forwarded by the window)

    /// Up and down: the next or previous submodule; the detail follows.
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let list = self.list.read(cx);
        let items = list.items();
        if items.is_empty() {
            return;
        }
        let current = list.list_selection().and_then(|s| items.iter().position(|i| Arc::ptr_eq(i, s)));
        let next = match current {
            Some(i) => (i as isize + delta).clamp(0, items.len() as isize - 1) as usize,
            None => 0,
        };
        let item = items[next].clone();
        self.scroll.scroll_to_item(next, gpui::ScrollStrategy::Nearest);
        self.list.update(cx, |list, cx| list.set_list_selection(Some(item), cx));
        cx.notify();
    }

    /// Esc, Backspace or Alt+Left go back to Changes; Enter opens the highlighted submodule. False when the key is
    /// not the pane's.
    pub fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let (key, modifiers) = (event.keystroke.key.as_str(), event.keystroke.modifiers);
        let none = !modifiers.control && !modifiers.alt && !modifiers.shift && !modifiers.platform;
        // An open menu has the keyboard (its own Esc, arrows and Enter).
        if self.more.is_open(cx) {
            return false;
        }
        let back = match key {
            "escape" | "backspace" => none,
            "left" => modifiers.alt && !modifiers.control && !modifiers.platform && !modifiers.shift,
            _ => false,
        };
        if back {
            self.list.update(cx, |list, cx| list.close(cx));
            return true;
        }
        if key == "enter" && none {
            let selected = self.list.read(cx).list_selection().cloned();
            if let Some(item) = selected {
                self.activate(&item, cx);
                return true;
            }
        }
        false
    }

    /// Opens the submodule, or initializes one that is not initialized (C#: the commands run with the row).
    fn activate(&mut self, item: &Arc<SubmoduleItem>, cx: &mut Context<Self>) {
        let actions = self.actions.clone();
        let entry = actions.read(cx).entry_of_item(item, cx);
        if item.is_initialized() {
            if actions.read(cx).open_blocked(Some(&entry), cx).is_none() {
                actions.update(cx, |actions, cx| actions.open(&entry, cx));
            }
        } else if actions.read(cx).initialize_blocked(Some(&entry), cx).is_none() {
            actions.update(cx, |actions, cx| actions.initialize(vec![entry], cx)).detach();
        }
    }

    fn select(&mut self, index: usize, clicks: usize, cx: &mut Context<Self>) {
        let Some(item) = self.list.read(cx).items().get(index).cloned() else { return };
        self.list.update(cx, |list, cx| list.set_list_selection(Some(item.clone()), cx));
        if clicks >= 2 {
            self.activate(&item, cx);
        }
    }

    fn initialize_row(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(item) = self.list.read(cx).items().get(index).cloned()
            && !item.is_initialized()
        {
            self.activate(&item, cx);
        }
    }

    // ---------------------------------------------------------------------------------------------------------
    // Drawing

    fn header(
        &mut self,
        palette: &Palette,
        count: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = *palette;
        let list = self.list.clone();
        let go = move |cx: &mut App| list.update(cx, |list, cx| list.close(cx));
        let by_key = go.clone();
        let back = back_button("submodules-back", "Back to Changes", &palette, move |_, cx| go(cx));
        let back = focus_stop(back, &self.stops[0], true, move |_, cx| by_key(cx), window, cx);
        let menu = self.more.menu.clone();
        let more = icon_button_named(
            "submodules-more",
            "More submodule actions",
            ic::MORE,
            15.,
            28.,
            palette.text_muted,
            palette.row_hover,
            palette.text,
            6.,
        )
        .on_click(cx.listener(|this, _, window, cx| this.toggle_more(window, cx)))
        .child(kit::probe("submodules:more"));
        let pane = cx.entity();
        let by_key = move |window: &mut Window, cx: &mut App| pane.update(cx, |this, cx| this.toggle_more(window, cx));
        let more = focus_stop(more, &self.stops[2], true, by_key, window, cx);
        let more = div().relative().child(more).child(menu);
        div()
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
                    .child(a11y::text(a11y::text_id("submodules-pane-title", "Submodules"), "Submodules")),
            )
            .child(div().ml(px(6.)).child(badge(count.to_string(), &palette)))
            .child(div().flex_1())
            .child(
                div().mr(px(2.)).child(probed(
                    "submodules:update-all",
                    command_button(
                        "submodules-update-all",
                        submodule_commands::UPDATE_ALL,
                        "Update all",
                        ButtonKind::Secondary,
                        cx,
                    )
                    .focus(&self.stops[1]),
                )),
            )
            .child(more)
    }
}

impl Render for SubmodulesPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let list = self.list.read(cx);
        if !list.is_open() {
            return div().into_any_element();
        }
        let count = list.count();
        let header = self.header(&palette, count, window, cx);
        let rows = uniform_list(
            "submodule-rows",
            count,
            cx.processor(move |this: &mut SubmodulesPane, range: Range<usize>, window, cx| {
                let palette = *Palette::get(cx);
                let framed = keyboard_in(&this.focus, window);
                let list = this.list.read(cx);
                let (items, selection) = (list.items().to_vec(), list.list_selection().cloned());
                let actions = this.actions.clone();
                range
                    .filter_map(|ix| {
                        let item = items.get(ix)?;
                        let selected = selection.as_ref().is_some_and(|s| Arc::ptr_eq(s, item));
                        Some(submodule_row(ix, items.len(), item, (selected, framed), &actions, &palette, cx))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .size_full()
        .track_scroll(&self.scroll);
        let bar = kit::scrollbar(&self.scroll, &palette);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(hline(palette.line))
            .child(
                div()
                    .id("submodule-list")
                    .a11y(A11y::list("Submodules", count))
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .child(rows)
                    .children(bar),
            )
            .into_any_element()
    }
}

/// A submodule row, 44 px: the path (name and muted folder) with the state tag at the right; under it the branch or
/// "detached", the checked-out commit and the recorded one, and Initialize on a row that is not initialized.
fn submodule_row(
    ix: usize,
    count: usize,
    item: &Arc<SubmoduleItem>,
    (selected, framed): (bool, bool),
    actions: &Entity<SubmoduleActions>,
    palette: &Palette,
    cx: &mut Context<SubmodulesPane>,
) -> Stateful<gpui::Div> {
    let palette = *palette;
    let (tag_color, tag_border) = match item.kind {
        SubmoduleStateKind::Attention => (palette.status_modified, palette.status_modified),
        SubmoduleStateKind::NotInitialized => (palette.accent, palette.accent),
        SubmoduleStateKind::UpToDate | SubmoduleStateKind::Checking => (palette.text_muted, palette.line_strong),
    };
    let tag = div()
        .flex_none()
        .flex()
        .items_center()
        .h(px(16.))
        .ml(px(8.))
        .mr(px(2.))
        .px(px(5.))
        .rounded(px(4.))
        .border_1()
        .border_color(tag_border)
        .text_size(px(10.5))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(tag_color)
        .child(item.state_text.clone());
    let initialize = (!item.is_initialized()).then(|| initialize_link(ix, item, actions, &palette, cx));
    let content = div()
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
                .child(div().flex_1().min_w(px(0.)).flex().child(path_text(
                    item.name().to_string(),
                    item.folder.clone(),
                    palette.text,
                    palette.text_muted,
                )))
                .child(tag),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .h(px(18.))
                .min_w(px(0.))
                .text_size(px(11.))
                .text_color(palette.text_muted)
                .child(div().min_w(px(0.)).truncate().whitespace_nowrap().child(item.detail_text.clone()))
                .when_some(initialize, |d, link| d.child(div().flex_none().child("  ·  ")).child(link)),
        );
    list_row(("submodule-item", ix), format!("submodule:{ix}"), 46., 6., (selected, framed), &palette, content)
        .a11y(A11y::option(item.accessible_name(), ix, count, selected))
        .when(selected, |d| d.aria_active_descendant())
        .tooltip(tip(item.tooltip.clone()))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| this.select(ix, event.click_count, cx)),
        )
}

/// "Initialize" in an uninitialized row's caption line: a link-like quiet button in the accent (C#:
/// `Button.inline-link`, 18 px high, 11 px text).
fn initialize_link(
    ix: usize,
    item: &Arc<SubmoduleItem>,
    actions: &Entity<SubmoduleActions>,
    palette: &Palette,
    cx: &mut Context<SubmodulesPane>,
) -> AnyElement {
    let palette = *palette;
    let command = command::command(submodule_commands::INITIALIZE, cx);
    let entry = actions.read(cx).entry_of_item(item, cx);
    let blocked = actions.read(cx).initialize_blocked(Some(&entry), cx);
    let enabled = blocked.is_none();
    let tooltip = blocked.unwrap_or_else(|| command.description.to_string());
    let mut spec = A11y::button(command.label.clone()).help(command.description.clone()).disabled(!enabled);
    if let Some(gesture) = command.gesture.clone() {
        spec = spec.shortcut(gesture);
    }
    div()
        .id(("submodule-initialize", ix))
        .a11y(spec)
        .flex_none()
        .flex()
        .items_center()
        .h(px(18.))
        .px(px(4.))
        .rounded(px(4.))
        .text_size(px(11.))
        .text_color(if enabled { palette.accent } else { palette.text_disabled })
        .tooltip(tip(tooltip))
        .child(kit::probe(format!("submodule-initialize:{ix}")))
        .child("Initialize")
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(move |s| s.bg(palette.row_hover))
                // The press is the button's, not the row's: it does not select the row.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| this.initialize_row(ix, cx)))
        })
        .into_any_element()
}
