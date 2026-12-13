//! The status row, 24 px under the title. Port of `Views/StatusBar.axaml(.cs)` over the shell's `StatusViewModel`. It
//! is two parts split at the sidebar seam, as in C#: on the left the path (or a notice and its buttons, or Back to the
//! superproject) with the folder and terminal buttons (`location.rs`, `notice.rs`, `back.rs`); on the right, over the
//! comparison, busy with its progress and Cancel, and errors with Details and Dismiss (`live.rs`).
//!
//! Owner: agent E. The whole row is one polite live region (C#: the `Live` grid's `LiveSetting="Polite"` named by
//! `Announcement`): the node `status-live` carries the view model's announcement, so a screen reader hears the busy
//! text, an error ("Error: …") and a notice with its buttons as they appear (`docs/RUST.md`, "Accessibility").
//!
//! An entity embedded as a cached area (`views::area`): it draws again only when the status view model, the command
//! registry (its bound commands), the operation tracker or the sidebar's width change, not on every frame of the
//! window. The buttons are real tab stops with focus handles of their own; the entity owns them.

mod back;
pub mod demo;
mod live;
mod location;
mod notice;

use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, ElementId, Entity, FocusHandle, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement, Render, SharedString, StatefulInteractiveElement as _, Styled, Subscription, Window, div,
    prelude::*, px,
};
use sgd_workspace::commands::workspace_commands;
use sgd_workspace::operations::OperationTracker;
use sgd_workspace::shell::StatusViewModel;

use crate::controls::a11y::{A11y, AccessibleExt as _, LiveSetting};
use crate::kit::tip;
use crate::palette::Palette;
use crate::views::command;
use crate::views::probe::probe_scope;
use crate::views::splitter::{self, SidebarWidth};

#[cfg(any(test, feature = "selfcheck"))]
mod tests;

pub struct StatusBar {
    status: Entity<StatusViewModel>,
    operations: Entity<OperationTracker>,
    sidebar: Option<Entity<SidebarWidth>>,
    focus: Focuses,
    /// The row drags and double-click-maximizes the window, as the title row above it does.
    drag: crate::views::title_bar::chrome::TitleDrag,
    _subscriptions: Vec<Subscription>,
}

/// The row's tab stops, in the order they can appear (C#: the visual order of `StatusBar.axaml`).
struct Focuses {
    notice: [FocusHandle; 2],
    back: FocusHandle,
    folder: FocusHandle,
    terminal: FocusHandle,
    cancel: FocusHandle,
    details: FocusHandle,
    dismiss: FocusHandle,
}

impl Focuses {
    fn new(cx: &mut App) -> Self {
        let handle = |cx: &mut App| cx.focus_handle().tab_stop(true);
        Focuses {
            notice: [handle(cx), handle(cx)],
            back: handle(cx),
            folder: handle(cx),
            terminal: handle(cx),
            cancel: handle(cx),
            details: handle(cx),
            dismiss: handle(cx),
        }
    }
}

impl StatusBar {
    pub fn new(status: Entity<StatusViewModel>, operations: Entity<OperationTracker>, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![crate::views::redraw_on(&status, cx)];
        if let Some(registry) = crate::views::command::registry(cx) {
            subscriptions.push(crate::views::redraw_on(&registry, cx));
        }
        // The left part follows the sidebar's width.
        let sidebar = splitter::model(cx);
        if let Some(sidebar) = &sidebar {
            subscriptions.push(crate::views::redraw_on(sidebar, cx));
        }
        let focus = Focuses::new(cx);
        StatusBar { status, operations, sidebar, focus, drag: Default::default(), _subscriptions: subscriptions }
    }

    /// The layout the window gives the cached area.
    pub fn area_style() -> gpui::StyleRefinement {
        gpui::StyleRefinement::default().flex_none().w_full().h(px(24.))
    }
}

impl Render for StatusBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let status = self.status.read(cx);
        let announcement: SharedString = status.announcement().into();
        let column = self.sidebar.as_ref().map_or(splitter::DEFAULT_WIDTH, |sidebar| sidebar.read(cx).width());
        let left = location::Left {
            width: px(column),
            path: status.idle_text().clone(),
            notice: notice::buttons(status, &self.operations, &self.focus.notice, window, cx),
            back: back::button(status, &self.focus.back, window, cx),
            folder: command_button(
                "open-folder",
                crate::kit::ic::FOLDER_OPEN,
                workspace_commands::OPEN_FOLDER,
                &self.focus.folder,
                cx,
            ),
            terminal: command_button(
                "open-terminal",
                crate::kit::ic::TERMINAL,
                workspace_commands::OPEN_TERMINAL,
                &self.focus.terminal,
                cx,
            ),
        };
        let right = live::Right::of(status, &self.focus, window, cx);
        let chrome = crate::views::title_bar::chrome::Chrome::current();
        probe_scope(
            cx.entity_id(),
            div()
                .id("status-live")
                .a11y(A11y::status(announcement, LiveSetting::Polite))
                .relative()
                .size_full()
                .flex()
                .flex_row()
                .text_size(px(12.))
                // The row is a drag region for the window, as the title row above it is; the capture phase sees
                // the presses the row's own buttons stop.
                .capture_any_mouse_down(cx.listener(move |this, event: &gpui::MouseDownEvent, window, _| {
                    if event.button == MouseButton::Left {
                        this.drag.pressed(chrome, event, window);
                    }
                }))
                .on_mouse_move(cx.listener(move |this, event: &gpui::MouseMoveEvent, window, _| {
                    this.drag.moved(chrome, event, window)
                }))
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseUpEvent, _, _| this.drag.released()),
                )
                .child(left.render(&palette))
                .child(right.render(&palette)),
        )
    }
}

/// How a chrome button on the status row is shaped (C#: `Button Classes="chrome …"`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Shape {
    /// An icon in 22 × 20 (`chrome icon status`).
    Icon,
    /// A text button in the muted chrome colour, 20 px high, 8 px padding (`chrome`: Cancel, Details).
    Text,
    /// A quiet text button in the chrome accent, 20 px high, 6 px padding (`chrome notice`).
    Notice,
}

type Press = Rc<dyn Fn(&mut Window, &mut App)>;

/// A button of the status row: one focus handle (a tab stop), the chrome look with its hover and keyboard focus ring,
/// a tooltip, an accessible name and help text, and a press (a click, Enter or Space on it).
#[derive(IntoElement)]
pub(super) struct ChromeButton {
    id: ElementId,
    focus: FocusHandle,
    shape: Shape,
    content: AnyElement,
    a11y: A11y,
    tooltip: Option<SharedString>,
    enabled: bool,
    on_press: Option<Press>,
    probe: Option<SharedString>,
}

impl ChromeButton {
    pub(super) fn new(
        id: impl Into<ElementId>,
        focus: &FocusHandle,
        shape: Shape,
        content: impl IntoElement,
        a11y: A11y,
    ) -> Self {
        ChromeButton {
            id: id.into(),
            focus: focus.clone(),
            shape,
            content: content.into_any_element(),
            a11y,
            tooltip: None,
            enabled: true,
            on_press: None,
            probe: None,
        }
    }

    /// A button bound to the command `command` (C#: `CommandBinder`): the command's tooltip, its label as the accessible
    /// name (or `name`), its description as the help text, its gesture as the shortcut; disabled while it cannot run;
    /// a press runs it.
    pub(super) fn bound(
        id: impl Into<ElementId>,
        focus: &FocusHandle,
        shape: Shape,
        content: impl IntoElement,
        command_id: &'static str,
        name: Option<&'static str>,
        cx: &App,
    ) -> Self {
        let command = command::command(command_id, cx);
        let mut a11y = A11y::button(name.map_or_else(|| command.label.clone(), SharedString::from))
            .help(command.description.clone())
            .disabled(!command.enabled);
        if let Some(gesture) = &command.gesture {
            a11y = a11y.shortcut(gesture.clone());
        }
        ChromeButton {
            id: id.into(),
            focus: focus.clone(),
            shape,
            content: content.into_any_element(),
            a11y,
            tooltip: Some(command.tooltip.clone()),
            enabled: command.enabled,
            on_press: Some(Rc::new(move |window, cx| {
                command::execute(command_id, window, cx);
            })),
            probe: None,
        }
    }

    /// Records the button's bounds for the view tests and the self-checks under `id` (`views::probe`).
    pub(super) fn probe(mut self, id: impl Into<SharedString>) -> Self {
        self.probe = Some(id.into());
        self
    }

    pub(super) fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    pub(super) fn on_press(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for ChromeButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let (fg, hover_fg) = match self.shape {
            Shape::Notice => (palette.chrome_accent, palette.chrome_accent),
            _ => (palette.chrome_muted, palette.chrome_text),
        };
        let focus = self.focus.tab_stop(self.enabled);
        let ring = self.enabled && focus.is_focused(window) && window.last_input_was_keyboard();
        let press = self.on_press;
        let mut button = div()
            .id(self.id)
            .group("status-button")
            .key_context("SgButton")
            .a11y(self.a11y)
            .relative()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .justify_center()
            .h(px(20.))
            .rounded(px(4.))
            .text_size(px(12.))
            .text_color(if self.enabled { fg } else { palette.chrome_line })
            .when(self.shape == Shape::Icon, |d| d.w(px(22.)))
            .when(self.shape == Shape::Text, |d| d.px(px(8.)))
            .when(self.shape == Shape::Notice, |d| d.px(px(6.)))
            .track_focus(&focus);
        if self.enabled {
            let (hover_bg, pressed_bg) = (palette.chrome_hover, palette.selector_bg);
            button = button
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                .active(move |s| s.bg(pressed_bg));
        }
        if let Some(text) = self.tooltip {
            button = button.tooltip(tip(text));
        }
        if self.enabled
            && let Some(handler) = press
        {
            let on_click = handler.clone();
            let click_focus = focus.clone();
            button = button.on_click(move |_, window, cx| {
                window.focus(&click_focus, cx);
                on_click(window, cx);
            });
            button = button.on_action(move |_: &crate::controls::button::Press, window, cx| handler(window, cx));
        }
        button
            .when(ring, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(-2.))
                        .left(px(-2.))
                        .right(px(-2.))
                        .bottom(px(-2.))
                        .rounded(px(8.))
                        .border(px(1.5))
                        .border_color(palette.chrome_accent),
                )
            })
            .children(self.probe.map(crate::kit::probe))
            .child(self.content)
    }
}

/// A button for a command that shows only an icon (C#: `Classes="chrome icon status"` with `CommandBinder.Command`).
fn command_button(
    id: &'static str,
    icon: &'static str,
    command_id: &'static str,
    focus: &FocusHandle,
    cx: &App,
) -> ChromeButton {
    let enabled = command::command(command_id, cx).enabled;
    ChromeButton::bound(id, focus, Shape::Icon, icon_glyph(icon, 14., enabled, Palette::get(cx)), command_id, None, cx)
        .probe(if command_id == workspace_commands::OPEN_FOLDER { "status:folder" } else { "status:terminal" })
}

/// GPUI SVG paths need an explicit foreground even when the parent sets its text color.
pub(super) fn icon_glyph(path: &'static str, size: f32, enabled: bool, palette: &Palette) -> gpui::Svg {
    let bright = palette.chrome_text;
    let color = if enabled { palette.chrome_muted } else { palette.chrome_line };
    crate::kit::icon(path, size, color)
        .when(enabled, |icon| icon.group_hover("status-button", move |style| style.text_color(bright)))
}
