//! The sync menu (C#: the `MenuFlyout` of `TitleBar.axaml.cs`): Fetch, Pull, Push, a separator and Rewrite remote
//! branch…, each bound to its command (label, gesture, icon, a tooltip that says why an item is disabled). It opens
//! under the sync group with the right edges aligned and the first enabled item focused, so the arrows and Enter work
//! at once; Escape, a click outside and a chosen item close it.
//!
//! Port of the menu part of `Views/TitleBar.axaml.cs` and of `CommandBinder`'s `MenuItem` case.

use gpui::{
    Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    ParentElement, Render, Role, StatefulInteractiveElement as _, Styled, Subscription, Window, actions, div,
    prelude::*, px,
};
use sgd_workspace::commands::CommandRegistry;
use sgd_workspace::shell::SyncViewModel;

use super::icons::icon_path;
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::kit::{icon, probe, tip};
use crate::palette::Palette;
use crate::views::command;

actions!(sg_sync_menu, [Next, Previous, First, Last, Activate, Close]);

pub fn bind_keys(cx: &mut gpui::App) {
    use gpui::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("down", Next, Some("SgSyncMenu")),
        KeyBinding::new("up", Previous, Some("SgSyncMenu")),
        KeyBinding::new("home", First, Some("SgSyncMenu")),
        KeyBinding::new("end", Last, Some("SgSyncMenu")),
        KeyBinding::new("enter", Activate, Some("SgSyncMenu")),
        KeyBinding::new("space", Activate, Some("SgSyncMenu")),
        KeyBinding::new("escape", Close, Some("SgSyncMenu")),
    ]);
}

/// The menu's width: the widest label with its gesture, in the C# menu's padding.
const WIDTH: f32 = 260.;

pub struct SyncMenu {
    focus: FocusHandle,
    /// The menu's entries; `None` is the separator.
    items: Vec<Option<&'static str>>,
    /// The highlighted entry (an index into `items`).
    highlighted: Option<usize>,
    _subscription: Subscription,
}

impl EventEmitter<DismissEvent> for SyncMenu {}

impl Focusable for SyncMenu {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SyncMenu {
    /// The menu, with its first enabled item highlighted and the keyboard in it.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let items = SyncViewModel::menu_items().to_vec();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let subscription = match command::registry(cx) {
            Some(registry) => cx.observe(&registry, |_, _, cx| cx.notify()),
            None => cx.observe_self(|_, cx| cx.notify()),
        };
        let mut this = Self { focus, items, highlighted: None, _subscription: subscription };
        this.highlighted = this.step(None, 1, cx);
        this
    }

    fn enabled(&self, index: usize, cx: &gpui::App) -> bool {
        self.items[index].is_some_and(|id| command::command(id, cx).enabled)
    }

    /// The next enabled entry after `from` in `direction` (the first or last one for `None`), or `from` when there is
    /// none.
    fn step(&self, from: Option<usize>, direction: isize, cx: &gpui::App) -> Option<usize> {
        let count = self.items.len() as isize;
        let mut index = match from {
            Some(from) => from as isize + direction,
            None if direction > 0 => 0,
            None => count - 1,
        };
        while (0..count).contains(&index) {
            if self.enabled(index as usize, cx) {
                return Some(index as usize);
            }
            index += direction;
        }
        from
    }

    fn next(&mut self, _: &Next, _: &mut Window, cx: &mut Context<Self>) {
        self.highlighted = self.step(self.highlighted, 1, cx);
        cx.notify();
    }

    fn previous(&mut self, _: &Previous, _: &mut Window, cx: &mut Context<Self>) {
        self.highlighted = self.step(self.highlighted, -1, cx);
        cx.notify();
    }

    fn first(&mut self, _: &First, _: &mut Window, cx: &mut Context<Self>) {
        self.highlighted = self.step(None, 1, cx);
        cx.notify();
    }

    fn last(&mut self, _: &Last, _: &mut Window, cx: &mut Context<Self>) {
        self.highlighted = self.step(None, -1, cx);
        cx.notify();
    }

    fn close(&mut self, _: &Close, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn activate(&mut self, _: &Activate, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.highlighted {
            self.run(index, window, cx);
        }
    }

    /// Closes the menu, then runs the item's command (it may open a dialog).
    fn run(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.items[index] else { return };
        if !self.enabled(index, cx) {
            return;
        }
        cx.emit(DismissEvent);
        command::execute(id, window, cx);
    }

    /// The access key of an item ("F" of "_Fetch"): typing it chooses the item.
    fn on_key_down(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        if stroke.modifiers.modified() || stroke.key.chars().count() != 1 {
            return;
        }
        let Some(registry) = command::registry(cx) else { return };
        let found = (0..self.items.len()).find(|&index| {
            self.items[index].is_some_and(|id| {
                let text = registry.read(cx).access_text(id);
                text.split_once('_').is_some_and(|(_, rest)| {
                    !rest.starts_with('_')
                        && rest.chars().next().is_some_and(|c| c.to_lowercase().eq(stroke.key.chars()))
                })
            })
        });
        if let Some(index) = found {
            cx.stop_propagation();
            self.run(index, window, cx);
        }
    }
}

impl Render for SyncMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let rows: Vec<_> = self
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let Some(id) = *item else {
                    return div().h(px(1.)).mx(px(0.)).my(px(4.)).bg(palette.line).into_any_element();
                };
                let view = command::command(id, cx);
                let registry = command::registry(cx);
                let mut a11y = A11y::new(Role::MenuItem, view.label.clone()).help(view.description.clone());
                if let Some(gesture) = view.gesture.clone() {
                    a11y = a11y.shortcut(gesture);
                }
                let a11y = a11y.disabled(!view.enabled);
                let path = registry
                    .as_ref()
                    .and_then(|registry: &Entity<CommandRegistry>| {
                        registry.read(cx).get(id).and_then(|command| command.icon().cloned())
                    })
                    .and_then(|key| icon_path(&key));
                let enabled = view.enabled;
                let highlighted = self.highlighted == Some(index);
                let (fg, muted) = if enabled {
                    (palette.text, palette.text_muted)
                } else {
                    (palette.text_disabled, palette.text_disabled)
                };
                div()
                    .id(("sync-menu-item", index))
                    .a11y(a11y)
                    .relative()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .pl(px(10.))
                    .pr(px(10.))
                    .pt(px(5.))
                    .pb(px(6.))
                    .rounded(px(4.))
                    .text_color(fg)
                    .when(enabled, |d| d.cursor_pointer())
                    .when(highlighted, |d| d.bg(palette.row_selected))
                    .when(!highlighted && enabled, |d| d.hover(move |s| s.bg(palette.row_hover)))
                    .tooltip(tip(view.tooltip.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| this.run(index, window, cx)))
                    .child(probe(format!("sync:menu:{index}")))
                    .children(path.map(|path| icon(path, 15., muted)))
                    .child(div().flex_1().child(view.label.clone()))
                    .children(view.gesture.clone().map(|gesture| div().text_color(muted).child(gesture)))
                    .into_any_element()
            })
            .collect();
        div()
            .id("sync-menu")
            .a11y(A11y::new(Role::Menu, "Sync options"))
            .key_context("SgSyncMenu")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::next))
            .on_action(cx.listener(Self::previous))
            .on_action(cx.listener(Self::first))
            .on_action(cx.listener(Self::last))
            .on_action(cx.listener(Self::activate))
            .on_action(cx.listener(Self::close))
            .on_key_down(cx.listener(|this, event, window, cx| this.on_key_down(event, window, cx)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            .occlude()
            .w(px(WIDTH))
            .p(px(4.))
            .rounded(px(8.))
            .bg(palette.raised_bg)
            .border_1()
            .border_color(palette.popup_line)
            .shadow_lg()
            .text_size(px(13.))
            .text_color(palette.text)
            .child(probe("sync:menu"))
            .children(rows)
    }
}
