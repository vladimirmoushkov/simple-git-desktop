//! A button or key press is drawn as soon as it is handled.
//!
//! GPUI draws a window when its vsync thread invalidates it, once per display refresh, so the frame that answers a
//! click waited for the next tick: half a frame on average (8 ms at 60 Hz), up to a whole one. A press now
//! invalidates the window itself. Windows sends `WM_PAINT` as soon as the message queue is empty, and GPUI draws
//! then if the press changed anything (it presents without waiting for vsync, `Present(0, 0)`), otherwise it does
//! nothing. Pointer moves and the wheel stay on the vsync ticks: they come at a high rate and GPUI paces them.

use gpui::Window;

#[cfg(windows)]
#[link(name = "user32")]
unsafe extern "system" {
    fn InvalidateRect(hwnd: isize, rect: *const core::ffi::c_void, erase: i32) -> i32;
}

/// Asks for the window to be drawn once the current input has been handled, instead of at the next vsync tick.
pub fn draw_soon(window: &Window) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        // GPUI's own `Window::window_handle` (its handle type) shadows the trait method.
        if let Ok(RawWindowHandle::Win32(handle)) = HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
            // SAFETY: the handle is this window's own, alive while `window` is borrowed.
            unsafe { InvalidateRect(handle.hwnd.get(), core::ptr::null(), 0) };
        }
    }
    #[cfg(not(windows))]
    let _ = window;
}
