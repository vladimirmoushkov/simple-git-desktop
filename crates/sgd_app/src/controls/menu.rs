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
//! - **Access keys** (C#: `CommandBinder` gives each `MenuItem` the registry's `AccessText`, "_Fetch"): an item whose
//!   command has an access key draws that letter underlined, says "(Alt+F)" in its help text and is chosen by typing
//!   the letter while the menu is open. Not on macOS, where Avalonia has none either (`access_keys::enabled_here`).
//! - **Accessibility.** A menu named `name` with one menu item per command, each with its help text, shortcut and
//!   disabled state; the highlighted item is its active value, as the drop-down does.
//!
//! The menu is an entity the owner embeds with `.child(menu)`; it draws nothing while closed.

use std::rc::Rc;

use gpui::{
    Anchor, App, Bounds, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, Pixels, Point, Render, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, actions, anchored, deferred, div, point, prelude::*, px,
};

use super::a11y::{A11y, AccessibleExt as _};
use super::access_keys::{self, Marked};
use crate::kit::{popup_bounds, set_popup_open, tip};
use crate::palette::Palette;
use crate::views::command;

/// The menu's default least width, in pixels.
pub const DEFAULT_MIN_WIDTH: f32 = 180.;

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
    /// A command; its icon is the command's own (`CommandSpec::icon`), when the menu can draw it.
    Command(&'static str),
    /// A command with an icon of the item's own (an icon key such as `IconFetch`, see `menu_icon`).
    WithIcon(&'static str, &'static str),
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
    /// A focused control's own shortcut (for example Copy in the comparison).
    pub gesture: Option<SharedString>,
    pub tooltip: SharedString,
    pub enabled: bool,
    pub checked: Option<bool>,
    pub run: MenuRun,
}

/// What `open_custom` shows: commands, separators and items with their own action.
#[derive(Clone)]
pub enum MenuChoice {
    Command(&'static str),
    /// A command with an icon of the item's own.
    WithIcon(&'static str, &'static str),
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
        /// The command's icon key (`IconCopy`), drawn when the menu knows it.
        icon: Option<SharedString>,
        enabled: bool,
        detail: Option<SharedString>,
        checked: Option<bool>,
        /// Its own action; a command's row has none.
        run: Option<MenuRun>,
        /// The label with its access key marked, when the command has one.
        access: Option<Rc<Marked>>,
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
    /// Watches the commands: what a command offers can change while the menu is open.
    _commands: Option<Subscription>,
}

pub struct CommandMenu {
    name: SharedString,
    min_width: f32,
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
        let id = cx.entity_id();
        cx.on_release(move |_, cx| set_popup_open(id, false, cx)).detach();
        Self {
            name: name.into(),
            min_width: DEFAULT_MIN_WIDTH,
            focus: cx.focus_handle(),
            open: None,
            return_focus: None,
        }
    }

    /// The least width the menu has from now on (default 180 px; C#'s sync menu is about 300).
    pub fn set_min_width(&mut self, width: f32) {
        self.min_width = width;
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
                MenuEntry::WithIcon(id, icon) => MenuChoice::WithIcon(id, icon),
                MenuEntry::Separator => MenuChoice::Separator,
            })
            .collect();
        self.open_custom(position, anchor, &choices, window, cx);
    }

    #[cfg(any(test, feature = "selfcheck"))]
    pub(crate) fn has_icon(&self, id: &str) -> bool {
        self.open.as_ref().is_some_and(|open| {
            open.rows.iter().any(|row| {
                matches!(row,
            Row::Item { id: key, icon: Some(icon), .. } if key.as_ref() == id && menu_icon(icon).is_some())
            })
        })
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
                    description: item.tooltip.clone(),
                    tooltip: item.tooltip.clone(),
                    gesture: item.gesture.clone(),
                    icon: command::registry(cx).and_then(|registry| {
                        registry.read(cx).get(&item.id).and_then(|command| command.icon().cloned())
                    }),
                    enabled: item.enabled,
                    detail: item.detail.clone(),
                    checked: item.checked,
                    run: Some(item.run.clone()),
                    access: None,
                }),
                MenuChoice::Command(id) | MenuChoice::WithIcon(id, _) => {
                    let id = *id;
                    let own_icon = match entry {
                        MenuChoice::WithIcon(_, icon) => Some(SharedString::from(*icon)),
                        _ => None,
                    };
                    let command = command::command(id, cx);
                    if !command.visible {
                        continue;
                    }
                    let access = command::registry(cx)
                        .filter(|registry| registry.read(cx).get(id).is_some())
                        .map(|registry| Rc::new(Marked::parse(&registry.read(cx).access_text(id))))
                        .filter(|marked| marked.key().is_some() && access_keys::enabled_here());
                    rows.push(Row::Item {
                        id: command.id,
                        label: command.label,
                        description: command.description,
                        tooltip: command.tooltip,
                        gesture: command.gesture,
                        icon: own_icon.or_else(|| {
                            command::registry(cx).and_then(|registry| {
                                registry.read(cx).get(id).and_then(|command| command.icon().cloned())
                            })
                        }),
                        enabled: command.enabled,
                        detail: None,
                        checked: None,
                        run: None,
                        access,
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
        // As C#'s `MenuFlyout`: the first enabled item has the keyboard at once.
        let highlighted = rows.iter().position(|row| matches!(row, Row::Item { enabled: true, .. }));
        let commands = command::registry(cx).map(|registry| cx.observe(&registry, |this, _, cx| this.reread(cx)));
        self.open = Some(Open { position, anchor, rows, highlighted, _commands: commands });
        set_popup_open(cx.entity_id(), true, cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Takes over what the commands of the open menu offer now: some learn it after the menu opened, such as whether
    /// the file under the pointer is there.
    fn reread(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        for row in &mut open.rows {
            let Row::Item { id, enabled, tooltip, run: None, .. } = row else { continue };
            let now = command::command(id, cx);
            (*enabled, *tooltip) = (now.enabled, now.tooltip);
        }
        // (every line was greyed when the menu opened: the keys get their first line now)
        if open.highlighted.is_none() {
            open.highlighted = open.rows.iter().position(|row| matches!(row, Row::Item { enabled: true, .. }));
        }
        cx.notify();
    }

    /// Closes without choosing; focus returns to where it was.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.take().is_none() {
            return;
        }
        set_popup_open(cx.entity_id(), false, cx);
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

    /// A letter chooses the enabled item whose access key it is (as Windows menus do); any other key is not ours.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = &event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        let mut letters = event.keystroke.key.chars();
        let (Some(letter), None) = (letters.next(), letters.next()) else { return };
        let letter = letter.to_uppercase().next().unwrap_or(letter);
        let Some(open) = &self.open else { return };
        let found = open.rows.iter().position(
            |row| matches!(row, Row::Item { enabled: true, access: Some(access), .. } if access.key() == Some(letter)),
        );
        if let Some(index) = found {
            cx.stop_propagation();
            self.activate(index, window, cx);
        }
    }
}

impl Render for CommandMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(open) = &self.open else { return div().size_0().into_any_element() };
        let palette = *Palette::get(cx);
        let spoken = open
            .highlighted
            .and_then(|index| open.rows.get(index))
            .map(|row| match row {
                Row::Item { label, .. } => label.clone(),
                Row::Separator => SharedString::default(),
            })
            .unwrap_or_default();
        // A menu with radio items keeps the room of the check on every row, so the labels line up.
        let gutter = open.rows.iter().any(|row| matches!(row, Row::Item { checked: Some(_), .. }));
        // Likewise the icon's: a row without one starts its label where the others do.
        let icons = open.rows.iter().any(|row| matches!(row, Row::Item { icon: Some(_), .. }));
        let rows = open.rows.iter().enumerate().map(|(index, row)| match row {
            Row::Separator => div().h(px(1.)).mx(px(4.)).my(px(4.)).bg(palette.line).into_any_element(),
            Row::Item { id, label, description, tooltip, gesture, icon, enabled, detail, checked, access, .. } => {
                let highlighted = open.highlighted == Some(index);
                let enabled = *enabled;
                let name: SharedString = match detail {
                    Some(detail) => format!("{label}, {detail}").into(),
                    None => label.clone(),
                };
                let role = if checked.is_some() { Role::MenuItemRadio } else { Role::MenuItem };
                let help = match access {
                    Some(access) => {
                        access_keys::help_with(Some(description), access).unwrap_or_else(|| description.clone())
                    }
                    None => description.clone(),
                };
                let mut a11y = A11y::new(role, name).help(help);
                if let Some(checked) = checked {
                    a11y = a11y.toggled(*checked);
                }
                if let Some(gesture) = gesture {
                    a11y = a11y.shortcut(gesture.clone());
                }
                div()
                    .id(("menu-item", index))
                    .child(crate::kit::probe(format!("menu:{id}")))
                    .a11y(a11y.disabled(!enabled))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(24.))
                    .when(detail.is_none(), |d| d.h(px(27.)))
                    .when(detail.is_some(), |d| d.min_h(px(27.)).py(px(3.)))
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
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .when(gutter, |d| {
                                // The radio's dot (Avalonia's `MenuItemToggleType.Radio`), in a column as wide as an icon's.
                                let color = if enabled { palette.text } else { palette.text_disabled };
                                d.child(
                                    div()
                                        .flex_none()
                                        .size(px(15.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(*checked == Some(true), |d| {
                                            d.child(div().size(px(6.)).rounded_full().bg(color))
                                        }),
                                )
                            })
                            .when(icons && !gutter, |d| {
                                d.child(div().flex_none().size(px(15.)).children(
                                    icon.as_deref().and_then(menu_icon).map(|glyph| {
                                        glyph.draw(if enabled { palette.text_muted } else { palette.text_disabled })
                                    }),
                                ))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .child(div().whitespace_nowrap().child(match access {
                                        Some(access) => access.element(true),
                                        None => label.clone().into_any_element(),
                                    }))
                                    .children(detail.clone().map(|detail| {
                                        div()
                                            .max_w(px(360.))
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(palette.text_muted)
                                            .child(detail)
                                    })),
                            ),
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
                    .on_key_down(cx.listener(Self::on_key_down))
                    .occlude()
                    .min_w(px(self.min_width))
                    .py(px(4.))
                    .px(px(4.))
                    .rounded(px(8.))
                    .bg(palette.raised_bg)
                    .border_1()
                    .border_color(palette.popup_line)
                    .shadow_lg()
                    .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close(window, cx)))
                    .child(popup_bounds(cx.entity_id()))
                    .children(rows),
            ),
        )
        .with_priority(2)
        .into_any_element()
    }
}

/// An icon the menu draws: an embedded Lucide file, or path data (`Theme/Icons.axaml`) for those the app has no file
/// of.
enum MenuIcon {
    File(&'static str),
    Path(&'static str),
}

impl MenuIcon {
    fn draw(&self, color: gpui::Hsla) -> gpui::AnyElement {
        match self {
            MenuIcon::File(path) => crate::kit::icon(path, 15., color).into_any_element(),
            MenuIcon::Path(data) => crate::comparison::icons::icon(data, color, 15.).into_any_element(),
        }
    }
}

/// The command icon keys of the menus, as C#'s `CommandBinder` draws them in `MenuItem.Icon`.
fn menu_icon(key: &str) -> Option<MenuIcon> {
    Some(match key {
        "IconSelectAll" => MenuIcon::Path("M13 5 h8 M13 12 h8 M13 19 h8 M3 17 l2 2 l4 -4 M3 7 l2 2 l4 -4"),
        "IconClose" => MenuIcon::File(crate::kit::ic::CLOSE),
        "IconInvert" => MenuIcon::File("icons/refresh-cw.svg"),
        "IconCopy" => MenuIcon::File("icons/copy.svg"),
        "IconTerminal" => MenuIcon::File("icons/square-terminal.svg"),
        "IconFolderOpen" => MenuIcon::File("icons/folder-open.svg"),
        "IconUndo" => MenuIcon::File("icons/undo-2.svg"),
        "IconHistory" => MenuIcon::File("icons/history.svg"),
        "IconPlus" => MenuIcon::File("icons/plus.svg"),
        "IconMinus" => MenuIcon::File("icons/minus.svg"),
        "IconUser" => MenuIcon::File("icons/user.svg"),
        "IconArchive" => MenuIcon::File("icons/archive.svg"),
        "IconDelete" => MenuIcon::File("icons/trash-2.svg"),
        "IconFetch" => MenuIcon::Path(
            "M3 12 a9 9 0 0 1 9 -9 a9.75 9.75 0 0 1 6.74 2.74 L21 8 M21 3 v5 h-5 M21 12 a9 9 0 0 1 -9 9 a9.75 9.75 0 0 1 -6.74 -2.74 L3 16 M8 16 H3 v5",
        ),
        "IconPull" => MenuIcon::Path("M12 17 V3 M6 11 l6 6 l6 -6 M19 21 H5"),
        "IconPush" => MenuIcon::Path("M18 9 l-6 -6 l-6 6 M12 3 v14 M5 21 h14"),
        "IconPublish" => {
            MenuIcon::Path("M12 13 v8 M5 16.75 A7 7 0 1 1 15.71 9 h1.79 a4.5 4.5 0 0 1 1.5 8.742 M9 16 l3 -3 l3 3")
        }
        "IconSquash" => MenuIcon::Path(crate::comparison::icons::SQUASH),
        "IconCommit" => MenuIcon::Path(crate::comparison::icons::COMMIT),
        "IconOpenExternal" => MenuIcon::Path(
            "M15 3 h6 v6 M10 14 L21 3 M18 13 v6 a2 2 0 0 1 -2 2 H5 a2 2 0 0 1 -2 -2 V8 a2 2 0 0 1 2 -2 h6",
        ),
        "IconEdit" => MenuIcon::Path(
            "M21.174 6.812 a1 1 0 0 0 -3.986 -3.987 L3.842 16.174 a2 2 0 0 0 -0.5 0.83 l-1.321 4.352 a0.5 0.5 0 0 0 0.623 0.622 l4.353 -1.32 a2 2 0 0 0 0.83 -0.497 Z M15 5 l4 4",
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::kit::popup_hides_tooltip;

    fn item(id: &'static str) -> MenuChoice {
        MenuChoice::Item(MenuItemSpec {
            id: id.into(),
            label: id.into(),
            detail: None,
            gesture: None,
            tooltip: SharedString::default(),
            enabled: true,
            checked: None,
            run: Rc::new(|_, _| {}),
        })
    }

    #[gpui::test]
    fn an_open_menu_hides_the_tooltips_outside_it_and_keeps_its_own(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(Palette::light()));
        let (menu, window) = cx.add_window_view(|_, cx| CommandMenu::new("Actions", cx));
        let outside = point(px(4.), px(4.));
        let inside = point(px(120.), px(100.));
        assert!(!window.update(|_, cx| popup_hides_tooltip(outside, cx)), "no menu is open");

        menu.update_in(window, |menu, window, cx| {
            menu.open_custom(point(px(100.), px(80.)), Anchor::TopLeft, &[item("one"), item("two")], window, cx)
        });
        window.run_until_parked();
        window.update(|window, _| window.refresh());
        window.run_until_parked();
        assert!(window.update(|_, cx| popup_hides_tooltip(outside, cx)), "the trigger's tooltip is hidden");
        assert!(!window.update(|_, cx| popup_hides_tooltip(inside, cx)), "a tooltip inside the menu shows");

        menu.update_in(window, |menu, window, cx| menu.close(window, cx));
        assert!(!window.update(|_, cx| popup_hides_tooltip(outside, cx)), "closed: tooltips show again");
    }

    #[gpui::test]
    fn a_released_menu_does_not_keep_tooltips_hidden(cx: &mut TestAppContext) {
        let menu = cx.new(|cx| CommandMenu::new("Actions", cx));
        let outside = point(px(4.), px(4.));
        cx.update(|cx| crate::kit::set_popup_open(menu.entity_id(), true, cx));
        assert!(cx.update(|cx| popup_hides_tooltip(outside, cx)));
        // The menu goes away while it is open (its window closes): nothing is left hiding the tooltips.
        drop(menu);
        cx.update(|_| {}); // the release runs when an update ends
        assert!(!cx.update(|cx| popup_hides_tooltip(outside, cx)));
    }

    #[gpui::test]
    fn an_open_menu_gives_enter_no_greyed_line_and_the_first_line_that_comes(cx: &mut TestAppContext) {
        use std::cell::Cell;

        use sgd_workspace::commands::{CommandHandler, CommandRegistry, CommandSpec};

        let (ready, ran) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(0)));
        let registry = cx.new(|_| CommandRegistry::new(sgd_workspace::platform::OsFamily::Linux));
        registry.update(cx, |registry, cx| {
            registry.register(CommandSpec::new("test.later", "Later")).unwrap();
            let (ready, ran) = (ready.clone(), ran.clone());
            let handler = CommandHandler::new(move |_, _| ran.set(ran.get() + 1)).when(move |_| ready.get());
            registry.set_handler("test.later", handler, cx);
        });
        cx.update(|cx| {
            cx.set_global(Palette::light());
            cx.set_global(crate::dialogs::DialogCommands(registry.clone()));
        });
        let (menu, window) = cx.add_window_view(|_, cx| CommandMenu::new("Actions", cx));
        let refresh = |ready_now: bool, window: &mut gpui::VisualTestContext| {
            ready.set(ready_now);
            registry.update(window, |registry, cx| registry.refresh("test.later", cx));
            window.run_until_parked();
        };
        let enter = |window: &mut gpui::VisualTestContext| {
            menu.update_in(window, |menu, window, cx| menu.on_pick(&Pick, window, cx));
            window.run_until_parked();
        };

        menu.update_in(window, |menu, window, cx| {
            menu.open_at(point(px(100.), px(80.)), &[MenuEntry::Command("test.later")], window, cx)
        });
        window.run_until_parked();
        assert_eq!(menu.read_with(window, |menu, _| menu.open.as_ref().unwrap().highlighted), None);
        refresh(true, window);
        assert_eq!(menu.read_with(window, |menu, _| menu.open.as_ref().unwrap().highlighted), Some(0));
        refresh(false, window);
        enter(window);
        assert_eq!(ran.get(), 0, "Enter on a line that has just been greyed");
        refresh(true, window);
        enter(window);
        assert_eq!(ran.get(), 1);
    }

    #[test]
    fn the_icon_of_remove_is_one_the_menu_can_draw() {
        assert!(menu_icon("IconDelete").is_some());
    }
}
