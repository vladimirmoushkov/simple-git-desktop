//! Window chrome per OS. Port of `Platform/WindowChrome.cs` and `WindowChromeAdapter.cs` (docs/DESIGN.md, "Title"):
//!
//! - **Windows**: our own 46 × 44 caption buttons. Their window control areas give the system's hit-testing, so snap
//!   layouts on maximize, dragging the title and double-click maximize come from Windows itself.
//! - **macOS**: the native traffic lights at the left, the title content inset 78 px after them and no app icon (the
//!   traffic lights take its corner), no custom buttons. The title drags the window by hand (`start_window_move`) and
//!   a double click zooms. Unverified (no Mac at hand), as in the C# app.
//! - **Linux**: client decorations by default — custom buttons and resize edges over the move and maximize
//!   handling — because the app draws its own title row and a window manager's frame would add a second one.
//!   `SIMPLE_GIT_DESKTOP_LINUX_SYSTEM_FRAME=1` asks for the system frame instead (some compositors round and
//!   shadow the windows they frame; Mutter, for one, does not round a window it leaves undecorated). The title
//!   row moves the window by hand under either frame, as it is the drag region on Windows. Unverified across
//!   window managers, as in the C# app.
//!
//! Not ported: `X11Frame.cs` (it reads `_NET_FRAME_EXTENTS` through Xlib to fit a window to the screen before Avalonia
//! knows its frame; GPUI sizes the window from the work area it is given, and the frame is the compositor's).

use gpui::{
    Anchor, CursorStyle, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, ResizeEdge,
    Styled as _, TitlebarOptions, Window, WindowDecorations, div, point, px,
};
use sgd_workspace::platform::{OsFamily, OsInfo};

/// How the title row meets the window frame (C#: `ChromeKind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromeKind {
    /// Our caption buttons at the right (Windows; Linux with client decorations).
    CustomRight,
    /// The system's traffic lights at the left (macOS).
    NativeLeft,
    /// The window manager draws the frame and its buttons (Linux by default).
    SystemFrame,
}

/// The chrome of this OS (C#: `WindowChrome.Current`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chrome {
    pub kind: ChromeKind,
}

/// The app icon's column: 72 px before the repository chip.
const ICON_INSET: f32 = 72.;
/// Where the title content starts after macOS's traffic lights.
const TRAFFIC_LIGHT_INSET: f32 = 78.;
/// The width of the resize edges of a client-decorated window.
const RESIZE_EDGE: f32 = 6.;

impl Chrome {
    pub fn for_os(os: OsFamily, linux_system_frame: bool) -> Chrome {
        let kind = match os {
            OsFamily::MacOs => ChromeKind::NativeLeft,
            OsFamily::Windows => ChromeKind::CustomRight,
            OsFamily::Linux if linux_system_frame => ChromeKind::SystemFrame,
            OsFamily::Linux => ChromeKind::CustomRight,
        };
        Chrome { kind }
    }

    pub fn current() -> Chrome {
        let system_frame = std::env::var("SIMPLE_GIT_DESKTOP_LINUX_SYSTEM_FRAME").is_ok_and(|value| value == "1");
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

    /// The window's own move and maximize handling is ours everywhere but Windows, where the system hit-tests the
    /// caption. On Linux the title row is the drag region under the system frame too, as the row is on Windows: the
    /// frame's title bar is outside the client area, so nothing there would move the window from the row.
    pub fn moves_by_hand(self) -> bool {
        !cfg!(target_os = "windows")
    }

    /// What the window is opened with (`WindowOptions::titlebar`).
    pub fn titlebar_options(self) -> TitlebarOptions {
        TitlebarOptions {
            title: Some("Simple Git Desktop".into()),
            // The title row is drawn over the frame's own title (Windows, macOS); on Linux `decorations` decides.
            appears_transparent: self.kind != ChromeKind::SystemFrame,
            // The traffic lights sit in the middle of the 44 px row.
            traffic_light_position: (self.kind == ChromeKind::NativeLeft).then(|| point(px(14.), px(14.))),
        }
    }

    /// Client or server decorations (`WindowOptions::window_decorations`; X11 and Wayland).
    pub fn decorations(self) -> Option<WindowDecorations> {
        match (self.kind, OsInfo::current()) {
            (ChromeKind::CustomRight, OsFamily::Linux) => Some(WindowDecorations::Client),
            (ChromeKind::SystemFrame, OsFamily::Linux) => Some(WindowDecorations::Server),
            _ => None,
        }
    }

    /// The press on the title row, which the caller sees in the capture phase so it counts under the chips too: a
    /// second press without motion maximizes or restores the window. A single press does not move the window yet — the
    /// window manager's move would take the pointer and swallow that second press, so the move starts on the first
    /// motion past a few pixels ([`Chrome::drag_title`]) instead.
    pub fn press_title(self, click_count: usize, window: &mut Window) {
        if !self.moves_by_hand() {
            return;
        }
        if click_count == 2 {
            if cfg!(target_os = "macos") {
                window.titlebar_double_click();
            } else {
                window.zoom_window();
            }
        }
    }

    /// The pointer moved far enough with the title's press held: the window starts moving under the window manager.
    pub fn drag_title(self, window: &mut Window) {
        if self.moves_by_hand() {
            window.start_window_move();
        }
    }
}

/// How far the pointer must travel with a drag region's press held before the window starts moving: enough that a
/// click's jitter stays a click, and the double click's second press arrives.
const DRAG_START: f32 = 4.;

/// The press-and-drag state of a row that moves and maximizes the window: the title row and the status row both
/// are one, and the chips over the title row occlude it, so they report their presses here too.
#[derive(Default)]
pub struct TitleDrag {
    press: Option<gpui::Point<gpui::Pixels>>,
}

impl TitleDrag {
    /// A press on the row (in the capture phase, or reported by an occluding child): a single press only
    /// remembers where it started, so a double click's second press still arrives; a second press maximizes or
    /// restores the window.
    pub fn pressed(&mut self, chrome: Chrome, event: &gpui::MouseDownEvent, window: &mut Window) {
        self.press = (event.click_count == 1).then_some(event.position);
        chrome.press_title(event.click_count, window);
    }

    /// A pointer move over the row: once the held press has travelled past [`DRAG_START`], the window starts
    /// moving under the window manager, which then swallows the release — a drag never fires the control under
    /// the pointer.
    pub fn moved(&mut self, chrome: Chrome, event: &gpui::MouseMoveEvent, window: &mut Window) {
        if event.pressed_button == Some(MouseButton::Left)
            && let Some(origin) = self.press
            && (event.position.x - origin.x).abs() + (event.position.y - origin.y).abs() > px(DRAG_START)
        {
            self.press = None;
            chrome.drag_title(window);
        }
    }

    /// The held press ended without a move: whatever is under the pointer gets its click.
    pub fn released(&mut self) {
        self.press = None;
    }
}

/// The edges and corners that resize a client-decorated window (C#: `WindowDecorations.BorderOnly` gave Avalonia's
/// resize border); nothing for a window the system frames.
pub fn resize_edges(chrome: Chrome, window: &Window) -> Option<impl IntoElement> {
    use gpui::Decorations;
    if chrome.kind != ChromeKind::CustomRight || !matches!(window.window_decorations(), Decorations::Client { .. }) {
        return None;
    }
    if window.is_maximized() || window.is_fullscreen() {
        return None;
    }
    let edge = |id: &'static str, resize: ResizeEdge, cursor: CursorStyle, anchor: Anchor| {
        let size = px(RESIZE_EDGE);
        let base = div().id(id).absolute().cursor(cursor).on_mouse_down(MouseButton::Left, move |_, window, _| {
            window.start_window_resize(resize);
        });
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
    }

    #[test]
    fn a_mac_has_traffic_lights_at_the_left_78_px_of_inset_and_no_app_icon() {
        let chrome = Chrome::for_os(OsFamily::MacOs, false);
        assert_eq!(chrome.kind, ChromeKind::NativeLeft);
        assert!(!chrome.shows_caption_buttons() && !chrome.shows_app_icon());
        assert_eq!(chrome.leading_inset(), 78.);
        assert!(chrome.titlebar_options().traffic_light_position.is_some());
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
    }
}
