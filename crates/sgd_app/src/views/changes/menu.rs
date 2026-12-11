//! A popup menu: the context menu of the lists, the sections' More menus and the identity picker. Port of what
//! Avalonia's `MenuFlyout` gave `ChangesView.axaml` and `ComposerView.axaml`: a raised 8 px surface with 4 px padding,
//! items with 10 px padding (13 px text), a separator, radio items with a check, and a keyboard (Up, Down, Home, End,
//! Enter, Space, Esc).
//!
//! The menu is an entity its owner embeds (uncached) and opens with `open`; entries that name a command read the
//! command's label, tooltip and state while they draw (C#: `CommandBinder` on a `MenuItem`) and run it through the
//! registry; the other entries carry their own action. Focus moves to the menu while it is open and returns to the
//! handle the owner gave when it closes.
//!
//! Accessibility: a menu named by the owner, with `MenuItem` or `MenuItemRadio` nodes (the radio ones checked or not),
//! the command's description as help text and the gesture as shortcut.

use std::rc::Rc;

use gpui::accesskit::Role;
use gpui::{
    Anchor, App, Bounds, Context, FocusHandle, Focusable, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Pixels, Point, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    anchored, deferred, div, prelude::*, px,
};

use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::kit::{ic, icon, tip};
use crate::palette::Palette;
use crate::views::command::{command, execute};
use crate::workspace::{SelectNextRow, SelectPrevRow};

type Run = Rc<dyn Fn(&mut Window, &mut App)>;

/// One line of a menu.
#[derive(Clone)]
pub enum MenuEntry {
    /// A command: label, tooltip, enabled and visible follow it while the menu is drawn; choosing it runs it.
    Command(&'static str),
    /// An item with its own action (a section's Select all, which acts on that section).
    Action { label: SharedString, tooltip: SharedString, enabled: bool, run: Run },
    /// A radio item (the identity picker): the label, an optional caption under it, checked or not.
    Choice { label: SharedString, detail: Option<SharedString>, checked: bool, run: Run },
    Separator,
}

/// Where the menu opens.
#[derive(Clone, Copy, Debug)]
pub enum Placement {
    /// Its top left corner at a point of the window (a context menu).
    At(Point<Pixels>),
    /// Under `target`, its top right corner on the target's bottom right (`BottomEdgeAlignedRight`).
    BelowRight(Bounds<Pixels>),
    /// Over `target`, its bottom left corner on the target's top left (`TopEdgeAlignedLeft`).
    AboveLeft(Bounds<Pixels>),
}

pub struct PopupMenu {
    name: SharedString,
    entries: Vec<MenuEntry>,
    placement: Option<Placement>,
    highlighted: Option<usize>,
    focus: FocusHandle,
    /// Where focus returns when the menu closes.
    restore: FocusHandle,
    take_focus: bool,
}

impl Focusable for PopupMenu {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PopupMenu {
    pub fn new(name: impl Into<SharedString>, restore: FocusHandle, cx: &mut Context<Self>) -> Self {
        Self {
            name: name.into(),
            entries: Vec::new(),
            placement: None,
            highlighted: None,
            focus: cx.focus_handle(),
            restore,
            take_focus: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.placement.is_some()
    }

    /// Opens the menu with `entries`; the first enabled item is highlighted when `keyboard` is true (the menu was
    /// opened with a key).
    pub fn open(&mut self, entries: Vec<MenuEntry>, placement: Placement, keyboard: bool, cx: &mut Context<Self>) {
        self.entries = entries;
        self.placement = Some(placement);
        self.highlighted = None;
        self.take_focus = true;
        if keyboard {
            self.highlighted = self.step(None, 1, cx);
        }
        cx.notify();
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.placement.take().is_some() {
            self.highlighted = None;
            // Focus returns only when it is in the menu: a click elsewhere has already put it where it belongs.
            if self.focus.contains_focused(window, cx) || self.take_focus {
                window.focus(&self.restore, cx);
            }
            self.take_focus = false;
            cx.notify();
        }
    }

    /// The entries as they are listed now (for tests): label and enabled.
    pub fn items(&self, cx: &App) -> Vec<(String, bool)> {
        if !self.is_open() {
            return Vec::new();
        }
        self.entries
            .iter()
            .filter_map(|entry| match self.view(entry, cx)? {
                View::Item { label, enabled, .. } => Some((label.to_string(), enabled)),
                View::Separator => None,
            })
            .collect()
    }

    // ---------------------------------------------------------------------------------------------------------

    fn view(&self, entry: &MenuEntry, cx: &App) -> Option<View> {
        match entry {
            MenuEntry::Command(id) => {
                let command = command(id, cx);
                command.visible.then(|| View::Item {
                    label: command.label,
                    detail: None,
                    tooltip: Some(command.tooltip),
                    help: Some(command.description),
                    shortcut: command.gesture,
                    enabled: command.enabled,
                    checked: None,
                })
            }
            MenuEntry::Action { label, tooltip, enabled, .. } => Some(View::Item {
                label: label.clone(),
                detail: None,
                tooltip: Some(tooltip.clone()),
                help: None,
                shortcut: None,
                enabled: *enabled,
                checked: None,
            }),
            MenuEntry::Choice { label, detail, checked, .. } => Some(View::Item {
                label: label.clone(),
                detail: detail.clone(),
                tooltip: None,
                help: None,
                shortcut: None,
                enabled: true,
                checked: Some(*checked),
            }),
            MenuEntry::Separator => Some(View::Separator),
        }
    }

    /// The next enabled item after `from` in `direction`, wrapping (C#: `MenuFlyout` navigation).
    fn step(&self, from: Option<usize>, direction: isize, cx: &App) -> Option<usize> {
        let count = self.entries.len() as isize;
        if count == 0 {
            return None;
        }
        let mut index = match from {
            Some(index) => index as isize,
            None if direction > 0 => -1,
            None => count,
        };
        for _ in 0..count {
            index = (index + direction).rem_euclid(count);
            if matches!(self.view(&self.entries[index as usize], cx), Some(View::Item { enabled: true, .. })) {
                return Some(index as usize);
            }
        }
        None
    }

    fn move_highlight(&mut self, direction: isize, cx: &mut Context<Self>) {
        self.highlighted = self.step(self.highlighted, direction, cx);
        cx.notify();
    }

    fn jump(&mut self, last: bool, cx: &mut Context<Self>) {
        self.highlighted = self.step(None, if last { -1 } else { 1 }, cx);
        cx.notify();
    }

    /// Chooses entry `index`: the menu closes first, then the item runs.
    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.entries.get(index).cloned() else { return };
        match self.view(&entry, cx) {
            Some(View::Item { enabled: true, .. }) => {}
            _ => return,
        }
        self.close(window, cx);
        match entry {
            MenuEntry::Command(id) => {
                execute(id, window, cx);
            }
            MenuEntry::Action { run, .. } | MenuEntry::Choice { run, .. } => run(window, cx),
            MenuEntry::Separator => {}
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_open() || !event.keystroke.modifiers.number_of_modifiers().eq(&0) {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" | "tab" => self.close(window, cx),
            "enter" | "space" => {
                if let Some(index) = self.highlighted {
                    self.choose(index, window, cx);
                }
            }
            "home" => self.jump(false, cx),
            "end" => self.jump(true, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

enum View {
    Item {
        label: SharedString,
        detail: Option<SharedString>,
        tooltip: Option<SharedString>,
        help: Option<SharedString>,
        shortcut: Option<SharedString>,
        enabled: bool,
        checked: Option<bool>,
    },
    Separator,
}

impl Render for PopupMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(placement) = self.placement else { return div().into_any_element() };
        if std::mem::take(&mut self.take_focus) {
            window.focus(&self.focus, cx);
        }
        let palette = *Palette::get(cx);
        let this = cx.entity().downgrade();
        let views: Vec<(usize, View)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| self.view(entry, cx).map(|view| (index, view)))
            .collect();
        let highlighted = self.highlighted;
        let count = views.iter().filter(|(_, view)| matches!(view, View::Item { .. })).count();
        // Radio items have a check column; the others keep its room, so the labels line up (Avalonia's icon column).
        let gutter = views.iter().any(|(_, view)| matches!(view, View::Item { checked: Some(_), .. }));
        let mut position = 0;
        let rows: Vec<gpui::AnyElement> = views
            .into_iter()
            .map(|(index, view)| match view {
                View::Separator => div().my(px(3.)).h(px(1.)).mx(px(8.)).bg(palette.line).into_any_element(),
                View::Item { label, detail, tooltip, help, shortcut, enabled, checked } => {
                    let place = position;
                    position += 1;
                    let (select, hover) = (this.clone(), this.clone());
                    let name: SharedString = match &detail {
                        Some(detail) => format!("{label}, {detail}").into(),
                        None => label.clone(),
                    };
                    let role = if checked.is_some() { Role::MenuItemRadio } else { Role::MenuItem };
                    let mut spec = A11y::new(role, name).position(place, count).disabled(!enabled);
                    if let Some(checked) = checked {
                        spec = spec.toggled(checked);
                    }
                    if let Some(help) = help.filter(|help| !help.is_empty()) {
                        spec = spec.help(help);
                    }
                    if let Some(shortcut) = shortcut {
                        spec = spec.shortcut(shortcut);
                    }
                    let is_highlighted = highlighted == Some(index) && enabled;
                    div()
                        .id(("menu-item", index))
                        .a11y(spec)
                        .child(crate::kit::probe(format!("menu-item:{index}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .px(px(10.))
                        .pt(px(5.))
                        .pb(px(6.))
                        .rounded(px(4.))
                        .text_color(if enabled { palette.text } else { palette.text_disabled })
                        .when(enabled, |d| d.cursor_pointer())
                        .when(is_highlighted, |d| d.bg(palette.row_hover))
                        .when(enabled && !is_highlighted, |d| d.hover(move |s| s.bg(palette.row_hover)))
                        .when_some(tooltip.filter(|tooltip| !tooltip.is_empty()), |d, text| d.tooltip(tip(text)))
                        .on_mouse_move(move |_, _, cx| {
                            hover
                                .update(cx, |menu, cx| {
                                    if enabled && menu.highlighted != Some(index) {
                                        menu.highlighted = Some(index);
                                        cx.notify();
                                    }
                                })
                                .ok();
                        })
                        .on_click(move |_, window, cx| {
                            select.update(cx, |menu, cx| menu.choose(index, window, cx)).ok();
                        })
                        .when(gutter, |d| {
                            let checked = checked == Some(true);
                            d.child(div().w(px(20.)).flex_none().when(checked, |d| {
                                d.child(icon(ic::CHECK, 14., if enabled { palette.text } else { palette.text_disabled }))
                            }))
                        })
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w(px(0.))
                                .child(div().child(label))
                                .when_some(detail, |d, detail| {
                                    d.child(
                                        div()
                                            .max_w(px(360.))
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(palette.text_muted)
                                            .child(detail),
                                    )
                                }),
                        )
                        .into_any_element()
                }
            })
            .collect();
        let close = cx.weak_entity();
        let (anchor, attach) = match placement {
            Placement::At(point) => (Anchored::At(point), Anchor::TopLeft),
            Placement::BelowRight(target) => (Anchored::Attach(target, Anchor::BottomRight), Anchor::TopRight),
            Placement::AboveLeft(target) => (Anchored::Attach(target, Anchor::TopLeft), Anchor::BottomLeft),
        };
        let popup = anchored().anchor(attach).snap_to_window_with_margin(px(8.));
        let popup = match anchor {
            Anchored::At(point) => popup.position(point),
            Anchored::Attach(target, corner) => popup.attach(target, corner),
        };
        deferred(
            popup.child(
                div()
                    .id("popup-menu")
                    .occlude()
                    .a11y(A11y::new(Role::Menu, self.name.clone()))
                    .key_context("SgPopupMenu")
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key_down))
                    .on_action(cx.listener(|this, _: &SelectNextRow, _, cx| this.move_highlight(1, cx)))
                    .on_action(cx.listener(|this, _: &SelectPrevRow, _, cx| this.move_highlight(-1, cx)))
                    .on_mouse_down_out(move |_, window, cx| {
                        close.update(cx, |menu, cx| menu.close(window, cx)).ok();
                    })
                    .min_w(px(160.))
                    .p(px(4.))
                    .rounded(px(8.))
                    .bg(palette.raised_bg)
                    .border_1()
                    .border_color(palette.popup_line)
                    .shadow_lg()
                    .text_color(palette.text)
                    .text_size(px(13.))
                    .flex()
                    .flex_col()
                    .children(rows),
            ),
        )
        .with_priority(2)
        .into_any_element()
    }
}

enum Anchored {
    At(Point<Pixels>),
    Attach(Bounds<Pixels>, Anchor),
}
