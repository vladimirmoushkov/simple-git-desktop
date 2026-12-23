//! Pieces the stash pane, the Submodules pane and their rows in the Changes tab share (agent C): the full-width row
//! under the lists (C#: `Button.stash-row` in `Sidebar.axaml`), a list row's frame, the quiet icon buttons bound to
//! commands and command-bound text buttons. The menus are `controls::CommandMenu`.
//!
//! The rows follow the History rows' structure (an outer row with a 4 px margin and the rounded surface inside, the
//! 2 px accent bar when selected, a bounds probe `<list>:<index>`).

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Context, Div, ElementId, Entity, FocusHandle, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::*, px,
};

use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::controls::button::Press;
use crate::controls::{Button, ButtonKind};
use crate::controls::{CommandMenu, MenuEntry, MenuEvent};
use crate::kit::{self, badge, icon, icon_button_named, tip};
use crate::palette::Palette;
use crate::views::command::{self, command};
use crate::views::rows::{current_row_marks, selection_bar};

/// The full-width quiet row under the Changes lists ("Stashes 3", "Submodules 4 · 1 not initialized"): 32 px, a
/// hairline above, the icon, the title, the count badge, the caption in the accent and a chevron. A press, or Enter or
/// Space while the row has the keyboard focus (`focus`, a tab stop; C#: a `Button`), runs `on_press`. C#:
/// `Button.stash-row` and the grids of `StashRow` and `SubmodulesRow`.
#[allow(clippy::too_many_arguments)]
pub fn sidebar_row(
    id: &'static str,
    focus: &FocusHandle,
    window: &Window,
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
    let ring = focus.is_focused(window) && window.last_input_was_keyboard();
    let on_press = std::rc::Rc::new(on_press);
    let on_key = on_press.clone();
    div()
        .id(id)
        .key_context("SgButton")
        .track_focus(&focus.clone().tab_stop(true))
        .a11y(A11y::button(accessible_name))
        .relative()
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
        .on_action(move |_: &Press, window, cx| on_key(window, cx))
        .on_click(move |_, window, cx| on_press(window, cx))
        .child(kit::probe(id))
        .when(ring, |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(2.))
                    .bottom(px(2.))
                    .left(px(4.))
                    .right(px(4.))
                    .rounded(px(4.))
                    .border(px(1.5))
                    .border_color(palette.focus_ring),
            )
        })
        .child(icon(icon_path, 15., palette.text_muted))
        .child(div().ml(px(8.)).child(title))
        .child(div().ml(px(6.)).child(badge(count.to_string(), &palette)))
        .child(div().flex_1())
        .when_some(caption, |d, caption| {
            d.child(div().ml(px(8.)).mr(px(6.)).text_size(px(11.)).text_color(palette.accent).truncate().child(caption))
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
    (selected, framed): (bool, bool),
    palette: &Palette,
    content: impl IntoElement,
) -> Stateful<Div> {
    let palette = *palette;
    let hover = palette.row_hover;
    div().id(id).w_full().h(px(height)).py(px(1.)).px(px(4.)).cursor_pointer().child(kit::probe(probe_id)).child(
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
            .when(selected, |d| d.children(current_row_marks(framed, &palette)))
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
    let (fg, hover_bg) = if command.enabled {
        (palette.text_muted, palette.row_hover)
    } else {
        (palette.text_disabled, gpui::transparent_black())
    };
    let spec = command.a11y();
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
        button.cursor_pointer().hover(move |s| s.bg(hover_bg)).on_click(move |_, window, cx| {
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
    // The probe first: an absolutely placed child sits where it would have been in the flow.
    div().relative().child(kit::probe(name)).child(button).into_any_element()
}

/// A "More" button's menu (`controls::CommandMenu`) and the toggle: a press on the button while the menu is open closes
/// it (the menu closes itself on a press outside it, which is also this press, so the press that follows must not
/// open it again).
pub struct MenuHandle {
    pub menu: Entity<CommandMenu>,
    closed: Rc<Cell<Option<Instant>>>,
}

impl MenuHandle {
    /// The menu named `name`, and the subscription the owner keeps.
    pub fn new<T: 'static>(name: &'static str, cx: &mut Context<T>) -> (MenuHandle, Subscription) {
        let menu = cx.new(|cx| CommandMenu::new(name, cx));
        let closed = Rc::new(Cell::new(None));
        let writer = closed.clone();
        let subscription = cx.subscribe(&menu, move |_, _, _: &MenuEvent, _| writer.set(Some(Instant::now())));
        (MenuHandle { menu, closed }, subscription)
    }

    /// Opens the menu under the button whose bounds probe is `probe`, unless this press just closed it.
    pub fn toggle(&self, probe: &str, right_aligned: bool, entries: &[MenuEntry], window: &mut Window, cx: &mut App) {
        if self.closed.take().is_some_and(|at| at.elapsed() < Duration::from_millis(150)) {
            return;
        }
        let Some(bounds) = crate::views::probe::UiBounds::of(cx).get(probe) else { return };
        self.menu.update(cx, |menu, cx| menu.open_below(bounds, right_aligned, entries, window, cx));
    }

    pub fn is_open(&self, cx: &App) -> bool {
        self.menu.read(cx).is_open()
    }
}

/// A text a screen reader reads (a label node with the text as its value) drawn as a plain `div`, which wraps inside
/// a flex column as expected; `kind` makes the element id (see `a11y::text_id`).
pub fn text_node(kind: &'static str, text: impl Into<SharedString>) -> Stateful<Div> {
    let text: SharedString = text.into();
    div().id(crate::controls::a11y::text_id(kind, &text)).a11y(A11y::text(text.clone())).child(text)
}
