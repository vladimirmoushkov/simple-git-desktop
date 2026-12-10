//! A button or key press is drawn as soon as it is handled.
//!
//! GPUI draws a window when its vsync thread invalidates it, once per display refresh, so the frame that answers a
//! click waited for the next tick: half a frame on average (8 ms at 60 Hz), up to a whole one. A press now
//! invalidates the window itself. Windows sends `WM_PAINT` as soon as the message queue is empty, and GPUI draws
//! then if the press changed anything (it presents without waiting for vsync, `Present(0, 0)`), otherwise it does
//! nothing. The wheel is drawn early too, at most every 8 ms (`draw_soon_paced`); pointer moves stay on the vsync
//! ticks.
//!
//! A background read's result (a status, a History page, a commit's files, a diff) is drawn the same way when it is
//! handed back to the UI thread: `draw_main_soon` right before the update that applies it. It runs once per read,
//! never per frame, so it cannot turn into a draw loop.

use gpui::Window;

#[cfg(windows)]
#[link(name = "user32")]
unsafe extern "system" {
    fn InvalidateRect(hwnd: isize, rect: *const core::ffi::c_void, erase: i32) -> i32;
}

/// The main window, for `draw_main_soon` (0 until `set_main_window`, and after the window is gone).
static MAIN_WINDOW: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

fn hwnd(window: &Window) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    // GPUI's own `Window::window_handle` (its handle type) shadows the trait method.
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
        _ => 0,
    }
}

fn invalidate(hwnd: isize) {
    #[cfg(windows)]
    if hwnd != 0 {
        // SAFETY: invalidating a window handle that has since closed fails harmlessly.
        unsafe { InvalidateRect(hwnd, core::ptr::null(), 0) };
    }
    #[cfg(not(windows))]
    let _ = hwnd;
}

/// Asks for the window to be drawn once the current input has been handled, instead of at the next vsync tick.
pub fn draw_soon(window: &Window) {
    invalidate(hwnd(window));
}

/// `draw_soon` for input that can come at a high rate (the wheel, a touchpad's scrolling): at most one early frame
/// every 8 ms, about 120 a second; in between, the vsync tick draws as before.
pub fn draw_soon_paced(window: &Window) {
    thread_local! {
        static LAST: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
    }
    let now = std::time::Instant::now();
    if LAST.get().is_none_or(|last| now.duration_since(last) >= std::time::Duration::from_millis(8)) {
        LAST.set(Some(now));
        draw_soon(window);
    }
}

/// Remembers the main window for `draw_main_soon`. Call once, when it opens.
pub fn set_main_window(window: &Window) {
    MAIN_WINDOW.store(hwnd(window), std::sync::atomic::Ordering::Relaxed);
}

/// `draw_soon` for the main window, from code that has no `Window` at hand (a read's result coming back).
pub fn draw_main_soon() {
    invalidate(MAIN_WINDOW.load(std::sync::atomic::Ordering::Relaxed));
}
