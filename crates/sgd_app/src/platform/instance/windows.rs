//! A session-local mutex serializes launches before the first window exists. A private window
//! property identifies the target without relying on titles, display language or the GPUI class.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::time::{Duration, Instant};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::Foundation::{HWND, LPARAM, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetPropW, IsIconic, RemovePropW, SW_RESTORE, SetForegroundWindow, SetPropW, ShowWindowAsync,
};

pub(super) struct Instance {
    lock: OwnedHandle,
    marker: Vec<u16>,
    window: Option<HWND>,
}

impl Instance {
    pub(super) fn acquire(key: u64) -> io::Result<Option<Self>> {
        let name = format!("SimpleGitDesktop.Window.{key:016x}");
        let mutex: Vec<u16> = format!("Local\\{name}\0").encode_utf16().collect();
        let marker: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: null selects default attributes. The name is terminated and lives through the call.
        let raw = unsafe { CreateMutexW(ptr::null(), 0, mutex.as_ptr()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful call returned one owned handle, closed by OwnedHandle.
        let lock = unsafe { OwnedHandle::from_raw_handle(raw) };
        let start = Instant::now();
        let mut wait = 0;
        loop {
            // SAFETY: lock is live, and this runs on the initial thread before the GUI event loop.
            match unsafe { WaitForSingleObject(lock.as_raw_handle(), wait) } {
                WAIT_OBJECT_0 | WAIT_ABANDONED => return Ok(Some(Self { lock, marker, window: None })),
                WAIT_TIMEOUT => {}
                _ => return Err(io::Error::last_os_error()),
            }
            // An existing owner may still be starting. If it exits instead, the next wait takes
            // over. A slow owner retains the window even if startup exceeds the activation wait.
            if activate(&marker) || start.elapsed() >= Duration::from_secs(15) {
                return Ok(None);
            }
            wait = 40;
        }
    }

    pub(super) fn attach(&mut self, window: &mut gpui::Window, _: &mut gpui::App) {
        if let Ok(handle) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(handle) = handle.as_raw()
        {
            let hwnd = handle.hwnd.get() as HWND;
            // SAFETY: hwnd belongs to this new window. The property is a marker, never dereferenced.
            if unsafe { SetPropW(hwnd, self.marker.as_ptr(), hwnd) } == 0 {
                log::warn!("Could not register the application window: {}", io::Error::last_os_error());
            } else {
                self.window = Some(hwnd);
            }
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if let Some(hwnd) = self.window {
            // SAFETY: GPUI notifies window-close listeners before dropping the platform window.
            unsafe { RemovePropW(hwnd, self.marker.as_ptr()) };
        }
        // SAFETY: the mutex was acquired on this UI thread and the handle is still live.
        unsafe { ReleaseMutex(self.lock.as_raw_handle()) };
    }
}

fn activate(marker: &[u16]) -> bool {
    struct Search {
        name: *const u16,
        found: HWND,
    }
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> i32 {
        // SAFETY: EnumWindows runs synchronously. data points at the live Search below.
        let search = unsafe { &mut *(data as *mut Search) };
        // SAFETY: the enumerator supplies hwnd and the property name is null-terminated.
        if unsafe { GetPropW(hwnd, search.name) } == hwnd {
            search.found = hwnd;
            return 0;
        }
        1
    }
    let mut search = Search { name: marker.as_ptr(), found: ptr::null_mut() };
    // SAFETY: search and its marker outlive every callback. Only activate a window with our
    // exact marker. The OS decides whether this launch is entitled to foreground activation.
    unsafe {
        EnumWindows(Some(visit), ptr::from_mut(&mut search) as LPARAM);
        if search.found.is_null() {
            return false;
        }
        if IsIconic(search.found) != 0 {
            ShowWindowAsync(search.found, SW_RESTORE);
        }
        SetForegroundWindow(search.found);
    }
    true
}
