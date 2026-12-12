//! The seam between the sidebar and the comparison, and the splitter that moves it. Port of `MainWindow.axaml`'s
//! `Rectangle` seam and `SidebarSplitter` (a `GridSplitter`, "Resize the sidebar") with `ColumnDefinition`'s
//! `Width="382" MinWidth="258" MaxWidth="540"`, and of `MainWindow.RestoreLayout`'s width.
//!
//! - `SidebarWidth` is the model: the sidebar's width in logical pixels (382 by default, 258 to 540). The window owns
//!   it and sets it as a global, so the status row's left part and the title's repository chip, which follow the
//!   sidebar (C#: `TitleBar.SidebarWidth`, `StatusBar.SidebarWidth`), read it with `sidebar_width` or
//!   `sidebar_column_width` (the width and the seam's 1 px).
//! - `Splitter` is the handle: 7 px wide, 3 px either side of the seam. Dragging it, or Left and Right on it (10 px a
//!   key press, Avalonia's `KeyboardIncrement`), resizes the sidebar. It is in the tab order, after the sidebar, and
//!   announces itself as a splitter named "Resize the sidebar" with the width as its value.
//! - The width is kept in the settings (`SidebarWidth`) like C#'s, shortly after it stops changing; the window
//!   restores it when it opens (`SidebarWidth::restored`).

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Global, Pixels, Render, Window, actions, div, prelude::*, px,
};

use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::palette::Palette;

/// The sidebar's width when nothing was saved (C#: the column's `Width="382"`).
pub const DEFAULT_WIDTH: f32 = 382.;
/// The narrowest and widest sidebar (C#: the column's `MinWidth` and `MaxWidth`).
pub const MIN_WIDTH: f32 = 258.;
pub const MAX_WIDTH: f32 = 540.;
/// What one Left or Right press moves the seam (Avalonia's `GridSplitter.KeyboardIncrement`).
pub const KEY_STEP: f32 = 10.;
/// The seam's thickness.
pub const SEAM: f32 = 1.;
/// How far the handle reaches either side of the seam (C#: `Margin="-3,0"`).
const REACH: f32 = 3.;

/// The sidebar's width. C#: the width of `Root.ColumnDefinitions[0]`.
pub struct SidebarWidth {
    width: f32,
    /// Where inside the handle the pointer took hold, while a drag runs.
    grab: f32,
}

/// The width changed (the window keeps it in the settings).
pub struct WidthChanged;

impl EventEmitter<WidthChanged> for SidebarWidth {}

/// The window's `SidebarWidth`, for the views that follow it.
#[derive(Clone)]
pub struct SidebarLayout(pub Entity<SidebarWidth>);

impl Global for SidebarLayout {}

impl SidebarWidth {
    /// A width kept in the settings: clamped like C#'s `RestoreLayout`; none gives the default.
    pub fn restored(saved: Option<f64>) -> Self {
        SidebarWidth { width: saved.map_or(DEFAULT_WIDTH, |width| clamp(width as f32)), grab: 0. }
    }

    pub fn width(&self) -> f32 {
        self.width
    }

    /// Moves the seam to `width` (clamped to 258 and 540); notifies only when it changed.
    pub fn set(&mut self, width: f32, cx: &mut Context<Self>) {
        let width = clamp(width);
        if (width - self.width).abs() < f32::EPSILON {
            return;
        }
        self.width = width;
        cx.emit(WidthChanged);
        cx.notify();
    }
}

fn clamp(width: f32) -> f32 {
    // A non-number (a hand-edited settings file) is the default, as an unparsable column width would be.
    if width.is_nan() { DEFAULT_WIDTH } else { width.clamp(MIN_WIDTH, MAX_WIDTH) }
}

/// The window's sidebar model, if it set one (a test that draws a view alone has none: the default).
pub fn model(cx: &App) -> Option<Entity<SidebarWidth>> {
    cx.try_global::<SidebarLayout>().map(|layout| layout.0.clone())
}

/// The sidebar's width now. Reading it while rendering does not subscribe: a cached view observes `model`.
pub fn sidebar_width(cx: &App) -> Pixels {
    px(model(cx).map_or(DEFAULT_WIDTH, |model| model.read(cx).width()))
}

/// The sidebar's width and the seam (C#'s title row has 382 + 1 px before the comparison's column).
pub fn sidebar_column_width(cx: &App) -> Pixels {
    sidebar_width(cx) + px(SEAM)
}

/// The seam: a 1 px line in the palette's `line`.
pub fn seam(palette: &Palette) -> impl IntoElement + use<> {
    div().w(px(SEAM)).flex_none().h_full().bg(palette.line)
}

actions!(sg_splitter, [Narrower, Wider, Home, End]);

/// Left and Right on the focused handle (the handle's own key context).
pub fn bind_keys(cx: &mut App) {
    use gpui::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("left", Narrower, Some("SgSplitter")),
        KeyBinding::new("right", Wider, Some("SgSplitter")),
        KeyBinding::new("home", Home, Some("SgSplitter")),
        KeyBinding::new("end", End, Some("SgSplitter")),
    ]);
}

/// What a drag of the handle carries (the drag itself is GPUI's: the window's body listens for its moves).
#[derive(Clone)]
pub struct SplitterDrag;

/// The handle. An entity: it owns its focus.
pub struct Splitter {
    width: Entity<SidebarWidth>,
    focus: FocusHandle,
    hover: bool,
}

impl Splitter {
    pub fn new(width: Entity<SidebarWidth>, cx: &mut Context<Self>) -> Self {
        Splitter { width, focus: cx.focus_handle().tab_stop(true), hover: false }
    }

    /// The handle's focus, for tests and the window's tab order.
    pub fn focus(&self) -> &FocusHandle {
        &self.focus
    }

    fn step(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.width.update(cx, |width, cx| {
            let next = width.width() + delta;
            width.set(next, cx);
        });
    }

    fn jump_to(&mut self, target: f32, cx: &mut Context<Self>) {
        self.width.update(cx, |width, cx| width.set(target, cx));
    }
}

impl gpui::Focusable for Splitter {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Splitter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let width = self.width.read(cx).width();
        let focused = self.focus.is_focused(window) && window.last_input_was_keyboard();
        let line = if focused || self.hover { palette.accent } else { gpui::transparent_black() };
        div()
            .id("sidebar-splitter")
            .key_context("SgSplitter")
            .track_focus(&self.focus)
            .a11y(A11y::new(gpui::Role::Splitter, "Resize the sidebar").value(format!("{} px", width.round() as i32)))
            .absolute()
            .top(px(0.))
            .bottom(px(0.))
            .left(px(width - REACH))
            .w(px(SEAM + 2. * REACH))
            .cursor(gpui::CursorStyle::ResizeLeftRight)
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.hover = *hovered;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Narrower, _, cx| this.step(-KEY_STEP, cx)))
            .on_action(cx.listener(|this, _: &Wider, _, cx| this.step(KEY_STEP, cx)))
            .on_action(cx.listener(|this, _: &Home, _, cx| this.jump_to(MIN_WIDTH, cx)))
            .on_action(cx.listener(|this, _: &End, _, cx| this.jump_to(MAX_WIDTH, cx)))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    // Like a click on an Avalonia `GridSplitter`: it takes the keyboard focus. Where in the handle the
                    // pointer took hold is kept: the seam follows the pointer from there (GPUI's drag offset is
                    // measured at the first move, not at the press).
                    window.focus(&this.focus, cx);
                    this.width.update(cx, |model, _| model.grab = f32::from(event.position.x) - (model.width - REACH));
                }),
            )
            .on_drag(SplitterDrag, |_, _, _, cx| cx.new(|_| gpui::EmptyView))
            .flex()
            .flex_row()
            .justify_center()
            // The visible seam stays where it is; the handle only brightens it while it is hovered or focused.
            .child(div().w(px(SEAM)).h_full().bg(line))
    }
}

impl SidebarWidth {
    /// The pointer moved to window x `x` during a drag of the handle: the seam goes under it (the handle's left edge is
    /// `REACH` px before the seam).
    pub fn drag_to(&mut self, x: f32, cx: &mut Context<Self>) {
        self.set(x - self.grab + REACH, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_width_is_clamped_like_the_column() {
        assert_eq!(SidebarWidth::restored(None).width(), 382.);
        assert_eq!(SidebarWidth::restored(Some(400.)).width(), 400.);
        assert_eq!(SidebarWidth::restored(Some(100.)).width(), 258.);
        assert_eq!(SidebarWidth::restored(Some(900.)).width(), 540.);
        assert_eq!(SidebarWidth::restored(Some(f64::NAN)).width(), 382.);
    }
}
