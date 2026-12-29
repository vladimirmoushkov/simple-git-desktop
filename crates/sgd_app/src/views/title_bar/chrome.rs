//! Window chrome per OS. Port of `Platform/WindowChrome.cs` and `WindowChromeAdapter.cs` (docs/DESIGN.md, "Title"):
//!
//! - **Windows**: our own 46 × 44 caption buttons. Their window control areas give the system's hit-testing, so snap
//!   layouts on maximize, dragging the title and double-click maximize come from Windows itself.
//! - **macOS**: extend content into the native titlebar, keep the traffic lights at the left and let the app
//!   recognize drags. A double click uses the system's titlebar preference.
//! - **Linux**: request client decorations unless SIMPLE_GIT_DESKTOP_LINUX_SYSTEM_FRAME=1. The compositor
//!   decides which frame actually appears. Re-evaluate the controls and resize regions when that changes.
//!
//! Not ported: `X11Frame.cs` (it reads `_NET_FRAME_EXTENTS` through Xlib to fit a window to the screen before Avalonia
//! knows its frame; GPUI sizes the window from the work area it is given, and the frame is the compositor's).

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Anchor, CursorStyle, Decorations, DispatchPhase, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, ResizeEdge, Styled as _, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowDecorations, WindowOptions, canvas, div, point, px,
};
use sgd_workspace::platform::{OsFamily, OsInfo};

/// How the title row meets the window frame (C#: `ChromeKind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromeKind {
    /// Our caption buttons at the right (Windows; Linux with client decorations).
    CustomRight,
    /// The system's traffic lights at the left (macOS).
    NativeLeft,
    /// The window manager draws the frame and its buttons (Linux fallback).
    SystemFrame,
}

/// The chrome of this OS (C#: `WindowChrome.Current`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chrome {
    os: OsFamily,
    pub kind: ChromeKind,
}

/// The app icon's column: 72 px before the repository chip.
const ICON_INSET: f32 = 72.;
/// Where the title content starts after macOS's traffic lights.
const TRAFFIC_LIGHT_INSET: f32 = 78.;
/// The width of the resize edges of a client-decorated window.
const RESIZE_EDGE: f32 = 6.;

/// The window's title while nothing is open, and what follows the repository's name otherwise.
pub const WINDOW_TITLE: &str = "Simple Git Desktop";

impl Chrome {
    pub fn for_os(os: OsFamily, linux_system_frame: bool) -> Chrome {
        let kind = match os {
            OsFamily::MacOs => ChromeKind::NativeLeft,
            OsFamily::Windows => ChromeKind::CustomRight,
            OsFamily::Linux if linux_system_frame => ChromeKind::SystemFrame,
            OsFamily::Linux => ChromeKind::CustomRight,
        };
        Chrome { os, kind }
    }

    pub fn current() -> Chrome {
        let system_frame = cfg!(target_os = "linux")
            && std::env::var("SIMPLE_GIT_DESKTOP_LINUX_SYSTEM_FRAME").is_ok_and(|value| value == "1");
        Chrome::for_os(OsInfo::current(), system_frame)
    }

    /// The custom minimize, maximize and close buttons are drawn.
    pub fn shows_caption_buttons(self) -> bool {
        self.kind == ChromeKind::CustomRight
    }

    /// The app icon across the title and status rows is drawn: not on a Mac, where the traffic lights take its corner.
    pub fn shows_app_icon(self) -> bool {
        self.kind != ChromeKind::NativeLeft
    }

    /// The width before the repository chip and the status row's path: the app icon's, or the traffic lights'.
    pub fn leading_inset(self) -> f32 {
        if self.kind == ChromeKind::NativeLeft { TRAFFIC_LIGHT_INSET } else { ICON_INSET }
    }

    /// Windows performs native non-client hit testing. The other platforms need a manual drag.
    pub fn moves_by_hand(self) -> bool {
        self.os != OsFamily::Windows
    }

    /// The compositor may choose a different frame, including after the first configure event.
    pub fn configured(self, decorations: Decorations) -> Self {
        if self.os == OsFamily::Linux {
            Self::for_os(self.os, matches!(decorations, Decorations::Server))
        } else {
            self
        }
    }

    /// Apply the same titlebar options to interactive windows and off-screen renders.
    pub fn options(self) -> WindowOptions {
        WindowOptions {
            titlebar: Some(self.titlebar_options()),
            window_decorations: self.decorations(),
            // AppKit still owns the traffic lights and the double-click preference. It shouldn't also
            // begin a native drag or hold up clicks destined for controls in our title row.
            app_owns_titlebar_drag: self.os == OsFamily::MacOs,
            window_background: if self.os == OsFamily::Linux {
                WindowBackgroundAppearance::Transparent
            } else {
                WindowBackgroundAppearance::Opaque
            },
            ..Default::default()
        }
    }

    fn rounded(self, decorations: Decorations, maximized: bool, fullscreen: bool) -> bool {
        self.os == OsFamily::Linux
            && !maximized
            && !fullscreen
            && matches!(decorations, Decorations::Client { tiling } if !tiling.is_tiled())
    }

    pub fn corner_radius(self, window: &Window) -> Pixels {
        if self.os == OsFamily::Linux
            && self.rounded(window.window_decorations(), window.is_maximized(), window.is_fullscreen())
        {
            px(12.)
        } else {
            px(0.)
        }
    }

    /// What the window is opened with (`WindowOptions::titlebar`).
    pub fn titlebar_options(self) -> TitlebarOptions {
        TitlebarOptions {
            title: Some(WINDOW_TITLE.into()),
            // The title row is drawn over the frame's own title (Windows, macOS); on Linux `decorations` decides.
            appears_transparent: self.kind != ChromeKind::SystemFrame,
            // The traffic lights sit in the middle of the 44 px row.
            traffic_light_position: (self.kind == ChromeKind::NativeLeft).then(|| point(px(14.), px(14.))),
        }
    }

    /// Client or server decorations (`WindowOptions::window_decorations`; X11 and Wayland).
    pub fn decorations(self) -> Option<WindowDecorations> {
        match (self.kind, self.os) {
            (ChromeKind::CustomRight, OsFamily::Linux) => Some(WindowDecorations::Client),
            (ChromeKind::SystemFrame, OsFamily::Linux) => Some(WindowDecorations::Server),
            _ => None,
        }
    }
}

/// One gesture spans the title, selector chips and status row. An occluding button never arms it.
/// Keep the consumed state through mouse-up so GPUI's subsequent click cannot open a selector.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
enum Gesture {
    #[default]
    Idle,
    Pressed(Point<Pixels>),
    Consumed,
}

impl Gesture {
    fn moved(&mut self, position: Point<Pixels>, left: bool) -> bool {
        let Self::Pressed(origin) = *self else { return false };
        if !left {
            *self = Self::Idle;
            return false;
        }
        let delta = position - origin;
        if delta.x.abs().max(delta.y.abs()) <= px(4.) {
            return false;
        }
        *self = Self::Consumed;
        true
    }

    fn released(&mut self) {
        if matches!(self, Self::Pressed(_)) {
            *self = Self::Idle;
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct TitleDrag(Rc<Cell<Gesture>>);

impl TitleDrag {
    #[cfg(any(test, feature = "selfcheck"))]
    pub(super) fn pending(&self) -> bool {
        matches!(self.0.get(), Gesture::Pressed(_))
    }

    pub fn pressed(&self, chrome: Chrome, event: &MouseDownEvent, window: &mut Window) {
        if !chrome.moves_by_hand() || window.is_fullscreen() || window.is_simple_fullscreen() {
            return;
        }
        match event.click_count {
            1 => self.0.set(Gesture::Pressed(event.position)),
            2 => {
                self.0.set(Gesture::Consumed);
                if chrome.os == OsFamily::MacOs {
                    window.titlebar_double_click();
                } else if window.is_resizable() && window.window_controls().maximize {
                    window.zoom_window();
                }
            }
            _ => self.0.set(Gesture::Idle),
        }
    }

    pub fn consumes(&self, click: &gpui::ClickEvent) -> bool {
        matches!(click, gpui::ClickEvent::Mouse(_)) && self.0.get() == Gesture::Consumed
    }

    /// Capture motion and release anywhere, even when the first move crosses the row boundary.
    /// The next down also resets a previous native drag whose mouse-up the window manager took.
    pub fn watch(&self) -> impl IntoElement + use<> {
        let drag = self.clone();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let state = drag.0.clone();
                window.on_mouse_event(move |_: &MouseDownEvent, phase, _, _| {
                    if phase == DispatchPhase::Capture {
                        state.set(Gesture::Idle);
                    }
                });
                let state = drag.0.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let mut gesture = state.get();
                    let start = gesture.moved(event.position, event.pressed_button == Some(MouseButton::Left));
                    state.set(gesture);
                    if start && !window.is_fullscreen() && !window.is_simple_fullscreen() {
                        window.start_window_move();
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, _| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        let mut gesture = drag.0.get();
                        gesture.released();
                        drag.0.set(gesture);
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }
}

/// The edges and corners that resize a client-decorated window (C#: `WindowDecorations.BorderOnly` gave Avalonia's
/// resize border); nothing for a window the system frames.
pub fn resize_edges(chrome: Chrome, window: &Window) -> Option<impl IntoElement> {
    if chrome.os != OsFamily::Linux || !window.is_resizable() || window.is_maximized() || window.is_fullscreen() {
        return None;
    }
    let Decorations::Client { tiling } = window.window_decorations() else { return None };
    if tiling == gpui::Tiling::tiled() {
        return None;
    }
    let edge = |id: &'static str, resize: ResizeEdge, cursor: CursorStyle, anchor: Anchor| {
        let size = px(RESIZE_EDGE);
        let blocked = match anchor {
            Anchor::TopLeft => tiling.top || tiling.left,
            Anchor::TopRight => tiling.top || tiling.right,
            Anchor::BottomLeft => tiling.bottom || tiling.left,
            Anchor::BottomRight => tiling.bottom || tiling.right,
            Anchor::TopCenter => tiling.top,
            Anchor::BottomCenter => tiling.bottom,
            Anchor::LeftCenter => tiling.left,
            Anchor::RightCenter => tiling.right,
        };
        let base =
            div().id(id).absolute().occlude().cursor(cursor).on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                window.start_window_resize(resize);
            });
        if blocked {
            return base.hidden();
        }
        match anchor {
            Anchor::TopLeft => base.top_0().left_0().size(size),
            Anchor::TopRight => base.top_0().right_0().size(size),
            Anchor::BottomLeft => base.bottom_0().left_0().size(size),
            Anchor::BottomRight => base.bottom_0().right_0().size(size),
            Anchor::TopCenter => base.top_0().left(size).right(size).h(size),
            Anchor::BottomCenter => base.bottom_0().left(size).right(size).h(size),
            Anchor::LeftCenter => base.left_0().top(size).bottom(size).w(size),
            Anchor::RightCenter => base.right_0().top(size).bottom(size).w(size),
        }
    };
    Some(
        div()
            .absolute()
            .size_full()
            .child(edge("resize-top", ResizeEdge::Top, CursorStyle::ResizeUpDown, Anchor::TopCenter))
            .child(edge("resize-bottom", ResizeEdge::Bottom, CursorStyle::ResizeUpDown, Anchor::BottomCenter))
            .child(edge("resize-left", ResizeEdge::Left, CursorStyle::ResizeLeftRight, Anchor::LeftCenter))
            .child(edge("resize-right", ResizeEdge::Right, CursorStyle::ResizeLeftRight, Anchor::RightCenter))
            .child(edge("resize-top-left", ResizeEdge::TopLeft, CursorStyle::ResizeUpLeftDownRight, Anchor::TopLeft))
            .child(edge("resize-top-right", ResizeEdge::TopRight, CursorStyle::ResizeUpRightDownLeft, Anchor::TopRight))
            .child(edge(
                "resize-bottom-left",
                ResizeEdge::BottomLeft,
                CursorStyle::ResizeUpRightDownLeft,
                Anchor::BottomLeft,
            ))
            .child(edge(
                "resize-bottom-right",
                ResizeEdge::BottomRight,
                CursorStyle::ResizeUpLeftDownRight,
                Anchor::BottomRight,
            )),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_draws_its_own_caption_buttons_after_the_app_icon() {
        let chrome = Chrome::for_os(OsFamily::Windows, false);
        assert_eq!(chrome.kind, ChromeKind::CustomRight);
        assert!(chrome.shows_caption_buttons() && chrome.shows_app_icon());
        assert_eq!(chrome.leading_inset(), 72.);
        let options = chrome.options();
        assert!(!chrome.moves_by_hand() && !options.app_owns_titlebar_drag);
        assert!(options.titlebar.unwrap().appears_transparent);
        assert!(options.window_decorations.is_none());
        assert_eq!(options.window_background, WindowBackgroundAppearance::Opaque);
    }

    #[test]
    fn a_mac_has_traffic_lights_at_the_left_78_px_of_inset_and_no_app_icon() {
        let chrome = Chrome::for_os(OsFamily::MacOs, false);
        assert_eq!(chrome.kind, ChromeKind::NativeLeft);
        assert!(!chrome.shows_caption_buttons() && !chrome.shows_app_icon());
        assert_eq!(chrome.leading_inset(), 78.);
        let options = chrome.options();
        assert!(chrome.moves_by_hand() && options.app_owns_titlebar_drag && options.is_movable);
        assert!(options.window_decorations.is_none());
        assert_eq!(options.window_background, WindowBackgroundAppearance::Opaque);
        let bar = options.titlebar.unwrap();
        assert!(bar.appears_transparent);
        assert_eq!(bar.traffic_light_position, Some(point(px(14.), px(14.))));
        assert_eq!(chrome.configured(Decorations::Server), chrome);
    }

    #[test]
    fn linux_draws_its_own_chrome_unless_the_system_frame_is_asked_for() {
        let client = Chrome::for_os(OsFamily::Linux, false);
        assert_eq!(client.kind, ChromeKind::CustomRight);
        assert!(client.shows_caption_buttons());
        assert!(client.titlebar_options().appears_transparent);
        assert!(client.moves_by_hand());
        let system = Chrome::for_os(OsFamily::Linux, true);
        assert_eq!(system.kind, ChromeKind::SystemFrame);
        assert!(!system.shows_caption_buttons() && system.shows_app_icon());
        assert!(!system.titlebar_options().appears_transparent);
        // The row is the drag region under the system frame too, as on Windows.
        assert!(system.moves_by_hand());
        assert_eq!(client.options().window_decorations, Some(WindowDecorations::Client));
        assert_eq!(system.options().window_decorations, Some(WindowDecorations::Server));
        assert_eq!(client.options().window_background, WindowBackgroundAppearance::Transparent);
        assert_eq!(client.configured(Decorations::Server), system);
        assert_eq!(system.configured(Decorations::Client { tiling: Default::default() }), client);
    }

    #[test]
    fn only_a_floating_client_frame_rounds_its_corners() {
        let chrome = Chrome::for_os(OsFamily::Linux, false);
        let floating = Decorations::Client { tiling: Default::default() };
        let tiled = Decorations::Client { tiling: gpui::Tiling { left: true, ..Default::default() } };
        assert!(chrome.rounded(floating, false, false));
        assert!(!chrome.rounded(Decorations::Server, false, false));
        assert!(!chrome.rounded(floating, true, false));
        assert!(!chrome.rounded(floating, false, true));
        assert!(!chrome.rounded(tiled, false, false));
        for os in [OsFamily::MacOs, OsFamily::Windows] {
            assert!(!Chrome::for_os(os, false).rounded(floating, false, false));
        }
    }

    #[test]
    fn releases_cancel_pending_moves_and_a_real_drag_only_starts_once() {
        let origin = point(px(100.), px(20.));
        let near = point(px(103.), px(22.));
        let far = point(px(101.), px(95.));
        let mut gesture = Gesture::Pressed(origin);
        assert!(!gesture.moved(near, true));
        gesture.released();
        assert!(!gesture.moved(far, true));
        assert_eq!(gesture, Gesture::Idle);
        let mut gesture = Gesture::Pressed(origin);
        assert!(!gesture.moved(far, false));
        assert!(!gesture.moved(far, true));
        let mut gesture = Gesture::Pressed(origin);
        assert!(gesture.moved(far, true));
        assert!(!gesture.moved(far, true));
        gesture.released();
        assert_eq!(gesture, Gesture::Consumed);
    }
}
