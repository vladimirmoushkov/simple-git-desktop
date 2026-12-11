//! A menu of commands (C#: `MenuFlyout` of `MenuItem`s bound with `CommandBinder`): the commit list's and the file
//! lists' context menus and the comparison's "More" menu.
//!
//! - **Items are commands.** A row shows the command's label (set when the menu opens, so "Copy 3 commit IDs" counts
//!   the selection as `RefreshMenuHeaders` does), its gesture at the right and the description as help text; one
//!   that cannot run is dimmed and its tooltip says why. Choosing a row closes the menu, then runs the command through
//!   `CommandRegistry::execute`, which checks again. A command that is not visible is left out, and separators never
//!   lead, trail or double up.
//! - **Opening.** `open_at` puts the top-left corner at a point (a right-click), `open_below` hangs it under a button
//!   (`Placement="BottomEdgeAlignedRight"`). The menu takes the keyboard (Up and Down, Home and End, Enter or Space
//!   chooses, Esc closes) and gives focus back to what had it when it closes; a click outside closes it.
//! - **Accessibility.** A menu named `name` with one menu item per command, each with its help text, shortcut and
//!   disabled state; the highlighted item is its active value, as the drop-down does.
//!
//! The menu is an entity the owner embeds with `.child(menu)`; it draws nothing while closed.

use std::rc::Rc;

use gpui::{
    Anchor, App, Bounds, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Point, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, actions, anchored, deferred, div, point, prelude::*, px,
};

use super::a11y::{A11y, AccessibleExt as _};
use crate::kit::tip;
use crate::palette::Palette;
use crate::views::command;

actions!(sg_menu, [Next, Previous, First, Last, Pick, Close]);

pub fn bind_keys(cx: &mut App) {
    use gpui::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("down", Next, Some("SgMenu")),
        KeyBinding::new("up", Previous, Some("SgMenu")),
        KeyBinding::new("home", First, Some("SgMenu")),
        KeyBinding::new("end", Last, Some("SgMenu")),
        KeyBinding::new("enter", Pick, Some("SgMenu")),
        KeyBinding::new("space", Pick, Some("SgMenu")),
        KeyBinding::new("escape", Close, Some("SgMenu")),
    ]);
}

/// What the owner asks a menu to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuEntry {
    Command(&'static str),
    Separator,
}

/// What an item runs.
pub type MenuRun = Rc<dyn Fn(&mut Window, &mut App)>;

/// An item that is not a command: its own action, an optional caption under the label and, for the radio items of a
/// picker, whether it is the current choice (`checked`: `Some`; every item of such a menu keeps room for the check).
#[derive(Clone)]
pub struct MenuItemSpec {
    pub id: SharedString,
    pub label: SharedString,
    pub detail: Option<SharedString>,
    pub tooltip: SharedString,
    pub enabled: bool,
    pub checked: Option<bool>,
    pub run: MenuRun,
}

/// What `open_custom` shows: commands, separators and items with their own action.
#[derive(Clone)]
pub enum MenuChoice {
    Command(&'static str),
    Separator,
    Item(MenuItemSpec),
}

/// A row as the open menu shows it.
#[derive(Clone)]
enum Row {
    Item {
        id: SharedString,
        label: SharedString,
        description: SharedString,
        tooltip: SharedString,
        gesture: Option<SharedString>,
        enabled: bool,
        detail: Option<SharedString>,
        checked: Option<bool>,
        /// Its own action; a command's row has none.
        run: Option<MenuRun>,
    },
    Separator,
}

/// One drawn item, for tests and the accessibility check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItemView {
    pub id: SharedString,
    pub label: SharedString,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuEvent {
    Closed,
}

struct Open {
    position: Point<Pixels>,
    anchor: Anchor,
    rows: Vec<Row>,
    highlighted: Option<usize>,
}

pub struct CommandMenu {
    name: SharedString,
    focus: FocusHandle,
    open: Option<Open>,
    return_focus: Option<FocusHandle>,
}

impl EventEmitter<MenuEvent> for CommandMenu {}

impl Focusable for CommandMenu {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl CommandMenu {
    /// `name` is the accessible name of the menu ("Commit actions").
    pub fn new(name: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self { name: name.into(), focus: cx.focus_handle(), open: None, return_focus: None }
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The items of the open menu, top to bottom (none while it is closed).
    pub fn items(&self) -> Vec<MenuItemView> {
        let Some(open) = &self.open else { return Vec::new() };
        open.rows
            .iter()
            .filter_map(|row| match row {
                Row::Item { id, label, enabled, .. } => {
                    Some(MenuItemView { id: id.clone(), label: label.clone(), enabled: *enabled })
                }
                Row::Separator => None,
            })
            .collect()
    }

    /// Opens with the top-left corner at `position` (window coordinates).
    pub fn open_at(
        &mut self,
        position: Point<Pixels>,
        entries: &[MenuEntry],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show(position, Anchor::TopLeft, entries, window, cx);
    }

    /// Opens under `bounds`, its right edge aligned with the button's (C#: `BottomEdgeAlignedRight`), or its left edge.
    pub fn open_below(
        &mut self,
        bounds: Bounds<Pixels>,
        right_aligned: bool,
        entries: &[MenuEntry],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if right_aligned {
            self.show(point(bounds.right(), bounds.bottom() + px(2.)), Anchor::TopRight, entries, window, cx);
        } else {
            self.show(point(bounds.left(), bounds.bottom() + px(2.)), Anchor::TopLeft, entries, window, cx);
        }
    }

    fn show(
        &mut self,
        position: Point<Pixels>,
        anchor: Anchor,
        entries: &[MenuEntry],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let choices: Vec<MenuChoice> = entries
            .iter()
            .map(|entry| match *entry {
                MenuEntry::Command(id) => MenuChoice::Command(id),
                MenuEntry::Separator => MenuChoice::Separator,
            })
            .collect();
        self.open_custom(position, anchor, &choices, window, cx);
    }

    /// Opens with commands, separators and items that carry their own action (a section's Select all, which acts on
    /// that section; the identity picker's radio items), the corner `anchor` of the menu at `position`.
    pub fn open_custom(
        &mut self,
        position: Point<Pixels>,
        anchor: Anchor,
        entries: &[MenuChoice],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut rows: Vec<Row> = Vec::new();
        for entry in entries {
            match entry {
                MenuChoice::Item(item) => rows.push(Row::Item {
                    id: item.id.clone(),
                    label: item.label.clone(),
                    description: SharedString::default(),
                    tooltip: item.tooltip.clone(),
                    gesture: None,
                    enabled: item.enabled,
                    detail: item.detail.clone(),
                    checked: item.checked,
                    run: Some(item.run.clone()),
                }),
                MenuChoice::Command(id) => {
                    let id = *id;
                    let command = command::command(id, cx);
                    if !command.visible {
                        continue;
                    }
                    rows.push(Row::Item {
                        id: command.id,
                        label: command.label,
                        description: command.description,
                        tooltip: command.tooltip,
                        gesture: command.gesture,
                        enabled: command.enabled,
                        detail: None,
                        checked: None,
                        run: None,
                    });
                }
                MenuChoice::Separator => {
                    if !matches!(rows.last(), None | Some(Row::Separator)) {
                        rows.push(Row::Separator);
                    }
                }
            }
        }
        while matches!(rows.last(), Some(Row::Separator)) {
            rows.pop();
        }
        if rows.is_empty() {
            return;
        }
        if self.open.is_none() {
            self.return_focus = window.focused(cx);
        }
        self.open = Some(Open { position, anchor, rows, highlighted: None });
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Closes without choosing; focus returns to where it was.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.take().is_none() {
            return;
        }
        match self.return_focus.take() {
            Some(handle) => window.focus(&handle, cx),
            None => window.blur(cx),
        }
        cx.emit(MenuEvent::Closed);
        cx.notify();
    }

    /// Chooses the item `id` as a click on it does (false when it is not in the menu or cannot run).
    pub fn choose(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(open) = &self.open else { return false };
        let Some(index) = open.rows.iter().position(|row| matches!(row, Row::Item { id: item, .. } if item == id))
        else {
            return false;
        };
        self.activate(index, window, cx)
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(Row::Item { id, enabled, run, .. }) =
            self.open.as_ref().and_then(|open| open.rows.get(index)).cloned()
        else {
            return false;
        };
        if !enabled {
            return false;
        }
        self.close(window, cx);
        // After the menu is gone and focus is back (a dialog the command opens takes the focus from there).
        let id: SharedString = id;
        window.defer(cx, move |window, cx| match run {
            Some(run) => run(window, cx),
            None => {
                command::execute(&id, window, cx);
            }
        });
        true
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        let items: Vec<usize> = open
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| matches!(row, Row::Item { enabled: true, .. }))
            .map(|(index, _)| index)
            .collect();
        if items.is_empty() {
            return;
        }
        let position = open.highlighted.and_then(|current| items.iter().position(|index| *index == current));
        let next = match position {
            Some(position) => (position as isize + delta).clamp(0, items.len() as isize - 1) as usize,
            None if delta >= 0 => 0,
            None => items.len() - 1,
        };
        open.highlighted = Some(items[next]);
        cx.notify();
    }

    fn on_next(&mut self, _: &Next, _window: &mut Window, cx: &mut Context<Self>) {
        self.step(1, cx);
    }

    fn on_previous(&mut self, _: &Previous, _window: &mut Window, cx: &mut Context<Self>) {
        self.step(-1, cx);
    }

    fn on_first(&mut self, _: &First, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.highlighted = None;
        }
        self.step(1, cx);
    }

    fn on_last(&mut self, _: &Last, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.highlighted = None;
        }
        self.step(-1, cx);
    }

    fn on_pick(&mut self, _: &Pick, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.open.as_ref().and_then(|open| open.highlighted) {
            self.activate(index, window, cx);
        }
    }

    fn on_close(&mut self, _: &Close, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
    }
}

impl Render for CommandMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(open) = &self.open else { return div().size_0().into_any_element() };
        let palette = *Palette::get(cx);
        let count = open.rows.iter().filter(|row| matches!(row, Row::Item { .. })).count();
        let spoken = open
            .highlighted
            .and_then(|index| open.rows.get(index))
            .map(|row| match row {
                Row::Item { label, .. } => label.clone(),
                Row::Separator => SharedString::default(),
            })
            .unwrap_or_default();
        let mut item_index = 0;
        // A menu with radio items keeps the room of the check on every row, so the labels line up.
        let gutter = open.rows.iter().any(|row| matches!(row, Row::Item { checked: Some(_), .. }));
        let rows = open.rows.iter().enumerate().map(|(index, row)| match row {
            Row::Separator => div().h(px(1.)).mx(px(4.)).my(px(4.)).bg(palette.line).into_any_element(),
            Row::Item { label, description, tooltip, gesture, enabled, detail, checked, .. } => {
                let position = item_index;
                item_index += 1;
                let highlighted = open.highlighted == Some(index);
                let enabled = *enabled;
                let name: SharedString = match detail {
                    Some(detail) => format!("{label}, {detail}").into(),
                    None => label.clone(),
                };
                let role = if checked.is_some() { Role::MenuItemRadio } else { Role::MenuItem };
                let mut a11y = A11y::new(role, name).help(description.clone()).position(position, count);
                if let Some(checked) = checked {
                    a11y = a11y.toggled(*checked);
                }
                if let Some(gesture) = gesture {
                    a11y = a11y.shortcut(gesture.clone());
                }
                div()
                    .id(("menu-item", index))
                    .a11y(a11y.disabled(!enabled))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(24.))
                    .when(detail.is_none(), |d| d.h(px(30.)))
                    .when(detail.is_some(), |d| d.min_h(px(30.)).py(px(3.)))
                    .px(px(12.))
                    .rounded(px(4.))
                    .text_size(px(13.))
                    .text_color(if enabled { palette.text } else { palette.text_disabled })
                    .when(enabled, |d| d.cursor_pointer())
                    .when(enabled && highlighted, |d| d.bg(palette.row_hover))
                    .when(enabled && !highlighted, |d| d.hover(move |s| s.bg(palette.row_hover)))
                    .when(!tooltip.is_empty(), |d| d.tooltip(tip(tooltip.clone())))
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if let Some(open) = &mut this.open
                            && open.highlighted != Some(index)
                        {
                            open.highlighted = Some(index);
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate(index, window, cx);
                    }))
                    .when(gutter, |d| {
                        // The radio's dot (Avalonia's `MenuItemToggleType.Radio`), in the icon column.
                        let color = if enabled { palette.text } else { palette.text_disabled };
                        d.child(div().w(px(51.)).flex_none().flex().items_center().when(*checked == Some(true), |d| {
                            d.child(div().ml(px(8.)).size(px(6.)).rounded_full().bg(color))
                        }))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(div().whitespace_nowrap().child(label.clone()))
                            .children(detail.clone().map(|detail| {
                                div()
                                    .max_w(px(360.))
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(palette.text_muted)
                                    .child(detail)
                            })),
                    )
                    .children(gesture.clone().map(|gesture| {
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(if enabled { palette.text_muted } else { palette.text_disabled })
                            .child(gesture)
                    }))
                    .into_any_element()
            }
        });
        deferred(
            anchored().position(open.position).anchor(open.anchor).snap_to_window_with_margin(px(8.)).child(
                div()
                    .id("menu")
                    .a11y(A11y::new(Role::Menu, self.name.clone()).value(spoken))
                    .key_context("SgMenu")
                    .track_focus(&self.focus)
                    .on_action(cx.listener(Self::on_next))
                    .on_action(cx.listener(Self::on_previous))
                    .on_action(cx.listener(Self::on_first))
                    .on_action(cx.listener(Self::on_last))
                    .on_action(cx.listener(Self::on_pick))
                    .on_action(cx.listener(Self::on_close))
                    .occlude()
                    .min_w(px(180.))
                    .py(px(4.))
                    .px(px(4.))
                    .rounded(px(8.))
                    .bg(palette.raised_bg)
                    .border_1()
                    .border_color(palette.popup_line)
                    .shadow_lg()
                    .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close(window, cx)))
                    .children(rows),
            ),
        )
        .with_priority(2)
        .into_any_element()
    }
}
