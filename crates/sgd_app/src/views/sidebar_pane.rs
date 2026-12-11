//! Pieces the stash pane, the Submodules pane and their rows in the Changes tab share (agent C): the full-width row
//! under the lists (C#: `Button.stash-row` in `Sidebar.axaml`), a list row's frame, the quiet icon buttons bound to
//! commands, command-bound text buttons and the menu flyout (C#: `MenuFlyout` with `CommandBinder` items).
//!
//! The rows follow the History rows' structure (an outer row with a 4 px margin and the rounded surface inside, the
//! 2 px accent bar when selected, a bounds probe `<list>:<index>`).

use std::rc::Rc;

use gpui::{
    Anchor, AnyElement, App, Div, ElementId, IntoElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, deferred, div, prelude::*, px,
};

use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::controls::{Button, ButtonKind};
use crate::kit::{self, badge, icon, icon_button_named, tip};
use crate::palette::Palette;
use crate::views::command::{self, command};
use crate::views::probe::UiBounds;
use crate::views::rows::selection_bar;

/// The full-width quiet row under the Changes lists ("Stashes 3", "Submodules 4 · 1 not initialized"): 32 px, a
/// hairline above, the icon, the title, the count badge, the caption in the accent and a chevron. A press runs
/// `on_press`. C#: `Button.stash-row` and the grids of `StashRow` and `SubmodulesRow`.
#[allow(clippy::too_many_arguments)]
pub fn sidebar_row(
    id: &'static str,
    icon_path: &'static str,
    title: &'static str,
    count: usize,
    caption: Option<String>,
    tooltip: String,
    accessible_name: String,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
    palette: &Palette,
) -> AnyElement {
    let palette = *palette;
    let hover = palette.row_hover;
    div()
        .id(id)
        .a11y(A11y::button(accessible_name))
        .flex_none()
        .w_full()
        .h(px(32.))
        .pl(px(12.))
        .pr(px(10.))
        .border_t_1()
        .border_color(palette.line)
        .flex()
        .flex_row()
        .items_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(palette.row_selected_inactive))
        .tooltip(tip(tooltip))
        .on_click(move |_, window, cx| on_press(window, cx))
        .child(kit::probe(id))
        .child(icon(icon_path, 15., palette.text_muted))
        .child(div().ml(px(8.)).child(title))
        .child(div().ml(px(6.)).child(badge(count.to_string(), &palette)))
        .child(div().flex_1())
        .when_some(caption, |d, caption| {
            d.child(
                div().ml(px(8.)).mr(px(6.)).text_size(px(11.)).text_color(palette.accent).truncate().child(caption),
            )
        })
        .child(icon(kit::ic::CHEVRON_RIGHT, 14., palette.text_muted))
        .into_any_element()
}

/// A list row: the outer row (`height` px with a 4 px margin, so a 44 px item is 46 and a 24 px one 26 as in the
/// History lists), the rounded surface and `content` inside it. `probe_id` is the row's bounds probe. The caller adds
/// `on_mouse_down`, the tooltip and the accessible role.
pub fn list_row(
    id: impl Into<ElementId>,
    probe_id: String,
    height: f32,
    right_padding: f32,
    selected: bool,
    palette: &Palette,
    content: impl IntoElement,
) -> Stateful<Div> {
    let palette = *palette;
    let hover = palette.row_hover;
    div()
        .id(id)
        .w_full()
        .h(px(height))
        .py(px(1.))
        .px(px(4.))
        .cursor_pointer()
        .child(kit::probe(probe_id))
        .child(
            div()
                .relative()
                .size_full()
                .rounded(px(4.))
                .pl(px(10.))
                .pr(px(right_padding))
                .flex()
                .flex_row()
                .items_center()
                .when(selected, |d| d.bg(palette.row_selected).child(selection_bar(&palette)))
                .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                .child(content),
        )
}

/// The quiet 28 px "Back" button of a pane's header (C#: `Button.icon` with the chevron-left icon).
pub fn back_button(
    id: &'static str,
    name: &'static str,
    palette: &Palette,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    icon_button_named(
        id,
        name,
        kit::ic::CHEVRON_LEFT,
        15.,
        28.,
        palette.text_muted,
        palette.row_hover,
        palette.text,
        6.,
    )
    .cursor_pointer()
    .on_click(move |_, window, cx| on_press(window, cx))
    .child(kit::probe(id))
}

/// A quiet icon button that runs a command (C#: `Button.icon` + `CommandBinder`): the command's tooltip (its
/// description and gesture, or why it cannot run), its label as the accessible name, muted while it cannot run.
pub fn command_icon_button(
    id: &'static str,
    command_id: &'static str,
    path: &'static str,
    palette: &Palette,
    cx: &App,
) -> Stateful<Div> {
    let command = command(command_id, cx);
    let (fg, hover_bg) =
        if command.enabled { (palette.text_muted, palette.row_hover) } else { (palette.text_disabled, gpui::transparent_black()) };
    let mut spec = A11y::button(command.label.clone()).help(command.description.clone()).disabled(!command.enabled);
    if let Some(gesture) = command.gesture.clone() {
        spec = spec.shortcut(gesture);
    }
    let button = div()
        .id(id)
        .a11y(spec)
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .size(px(28.))
        .rounded(px(6.))
        .tooltip(tip(command.tooltip.clone()))
        .child(icon(path, 15., fg))
        .child(kit::probe(id));
    if command.enabled {
        button
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(move |_, window, cx| {
                command::execute(command_id, window, cx);
            })
    } else {
        button
    }
}

/// A text button that runs a command: `text` as its content (C#: `Content="{Binding PullLatestText}"`), the command's
/// label as the accessible name, its tooltip (or why it is disabled), description and gesture; disabled while the
/// command cannot run.
pub fn command_button(
    id: &'static str,
    command_id: &'static str,
    text: impl Into<SharedString>,
    kind: ButtonKind,
    cx: &App,
) -> Button {
    let command = command(command_id, cx);
    let mut button = Button::new(id, text.into())
        .kind(kind)
        .enabled(command.enabled)
        .tooltip(command.tooltip.clone())
        .help(command.description.clone())
        .on_press(move |window, cx| {
            command::execute(command_id, window, cx);
        });
    if !command.label.is_empty() {
        button = button.accessible_name(command.label.clone());
    }
    if let Some(gesture) = command.gesture.clone() {
        button = button.shortcut(gesture);
    }
    button
}

/// `button` with a bounds probe `name` around it (the view tests and the self-checks click it).
pub fn probed(name: impl Into<SharedString>, button: Button) -> AnyElement {
    div().relative().child(button).child(kit::probe(name)).into_any_element()
}

// ---------------------------------------------------------------------------------------------------------------
// The menu flyout

/// One line of a menu.
#[derive(Clone, Copy, Debug)]
pub enum MenuEntry {
    /// A command: its label (as the registry has it now), its gesture, its tooltip (or why it cannot run).
    Command(&'static str),
    Separator,
}

/// Where an open menu is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MenuAt {
    /// Under the button that opened it (the pane draws it there).
    Button,
    /// At the pointer (a context menu).
    Pointer(gpui::Point<gpui::Pixels>),
}

/// The menu surface (C#: `MenuFlyout`): 4 px padding, 8 px radius, the popup line and shadow. A press on an enabled
/// item closes the menu and runs the command; a press outside it calls `on_close`.
/// `owner_probe` is the button that opened the menu: a press on it is left to the button (it toggles the menu).
pub fn menu(
    id: &'static str,
    name: &'static str,
    entries: &[MenuEntry],
    owner_probe: Option<&'static str>,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    palette: &Palette,
    cx: &App,
) -> Stateful<Div> {
    let palette = *palette;
    let on_close: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(on_close);
    let outside = on_close.clone();
    let items: Vec<AnyElement> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| match *entry {
            MenuEntry::Separator => div().h(px(1.)).my(px(4.)).mx(px(2.)).bg(palette.line).into_any_element(),
            MenuEntry::Command(command_id) => {
                let command = command(command_id, cx);
                let enabled = command.enabled;
                let mut spec = A11y::new(Role::MenuItem, command.label.clone())
                    .help(command.description.clone())
                    .disabled(!enabled);
                if let Some(gesture) = command.gesture.clone() {
                    spec = spec.shortcut(gesture);
                }
                let close = on_close.clone();
                div()
                    .id((id, index))
                    .a11y(spec)
                    .flex()
                    .flex_row()
                    .items_center()
                    .h(px(28.))
                    .px(px(10.))
                    .rounded(px(4.))
                    .gap(px(24.))
                    .text_color(if enabled { palette.text } else { palette.text_disabled })
                    .tooltip(tip(command.tooltip.clone()))
                    .child(kit::probe(format!("{id}:{index}")))
                    .child(div().flex_1().child(command.label.clone()))
                    .when_some(command.gesture.clone(), |d, gesture| {
                        d.child(div().text_size(px(11.)).text_color(palette.text_muted).child(gesture))
                    })
                    .when(enabled, |d| {
                        d.cursor_pointer().hover(move |s| s.bg(palette.row_hover)).on_click(move |_, window, cx| {
                            close(window, cx);
                            command::execute(command_id, window, cx);
                        })
                    })
                    .into_any_element()
            }
        })
        .collect();
    div()
        .id(id)
        .a11y(A11y::new(Role::Menu, name))
        .occlude()
        .on_mouse_down_out(move |event, window, cx| {
            let on_owner = owner_probe
                .and_then(|probe| UiBounds::of(cx).get(probe))
                .is_some_and(|bounds| bounds.contains(&event.position));
            if !on_owner {
                outside(window, cx);
            }
        })
        .min_w(px(200.))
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
        .children(items)
}

/// A menu drawn above the rest of the window at `anchor`'s corner of the element it is a child of (a `relative`
/// wrapper around the button), moved by `offset`.
pub fn popup(anchor: Anchor, offset: gpui::Point<gpui::Pixels>, content: impl IntoElement) -> impl IntoElement {
    deferred(gpui::anchored().anchor(anchor).snap_to_window_with_margin(px(8.)).offset(offset).child(content))
        .with_priority(1)
}

/// A menu drawn at a window position (a context menu).
pub fn popup_at(position: gpui::Point<gpui::Pixels>, content: impl IntoElement) -> impl IntoElement {
    deferred(
        gpui::anchored()
            .anchor(Anchor::TopLeft)
            .position(position)
            .snap_to_window_with_margin(px(8.))
            .child(content),
    )
    .with_priority(1)
}
