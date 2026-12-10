//! Platform implementations of `sgd_workspace::platform` interfaces. Port of `Desktop/Platform/FileWatcher.cs`
//! (C#: `FileSystemWatcher`).
//!
//! Windows: one thread per watched folder runs `ReadDirectoryChangesW` (recursive, overlapped, 64 KiB buffer) and
//! waits on the read and a stop event; a lost buffer (overflow) reports `None`. Other systems have no watcher yet: the
//! checkout then counts as possibly changed on every activation, which is correct, only slower.

use std::path::Path;

use sgd_workspace::platform::{ChangedCallback, FileWatcher, WatchHandle};

/// C#: `FileWatcher` (the platform's `IFileWatcher`).
pub struct PlatformFileWatcher;

impl FileWatcher for PlatformFileWatcher {
    fn watch(&self, folder: &Path, changed: ChangedCallback) -> anyhow::Result<WatchHandle> {
        imp::watch(folder, changed)
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use anyhow::{Result, bail};
    use sgd_workspace::platform::{ChangedCallback, WatchHandle};

    type Handle = isize;

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        event: Handle,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *mut c_void,
            disposition: u32,
            flags: u32,
            template: Handle,
        ) -> Handle;
        fn ReadDirectoryChangesW(
            directory: Handle,
            buffer: *mut c_void,
            length: u32,
            subtree: i32,
            filter: u32,
            returned: *mut u32,
            overlapped: *mut Overlapped,
            completion: *mut c_void,
        ) -> i32;
        fn CreateEventW(security: *mut c_void, manual_reset: i32, initial: i32, name: *const u16) -> Handle;
        fn SetEvent(event: Handle) -> i32;
        fn ResetEvent(event: Handle) -> i32;
        fn WaitForMultipleObjects(count: u32, handles: *const Handle, wait_all: i32, milliseconds: u32) -> u32;
        fn GetOverlappedResult(file: Handle, overlapped: *mut Overlapped, transferred: *mut u32, wait: i32) -> i32;
        fn CancelIoEx(file: Handle, overlapped: *mut Overlapped) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    const FILE_LIST_DIRECTORY: u32 = 0x1;
    const FILE_SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const INVALID_HANDLE_VALUE: Handle = -1;
    /// File and folder names, attributes, size, last write and creation.
    const FILTER: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x40;
    const INFINITE: u32 = u32::MAX;
    const BUFFER_BYTES: usize = 64 * 1024;

    /// Stops the thread and closes its handles when dropped.
    struct Watch {
        stop: Handle,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    // SAFETY: the handles are plain kernel handles, usable from any thread.
    unsafe impl Send for Watch {}
    unsafe impl Sync for Watch {}

    impl Drop for Watch {
        fn drop(&mut self) {
            // SAFETY: `stop` is a valid event handle until it is closed below, after the thread has ended.
            unsafe { SetEvent(self.stop) };
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            unsafe { CloseHandle(self.stop) };
        }
    }

    pub fn watch(folder: &Path, changed: ChangedCallback) -> Result<WatchHandle> {
        let wide: Vec<u16> = folder.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is a NUL-terminated UTF-16 path; the flags open a folder for overlapped change reads.
        let directory = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_ALL,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                0,
            )
        };
        if directory == INVALID_HANDLE_VALUE || directory == 0 {
            bail!("cannot open {} for watching: {}", folder.display(), std::io::Error::last_os_error());
        }
        // SAFETY: plain manual-reset events.
        let (io, stop) = unsafe {
            (
                CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null()),
                CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null()),
            )
        };
        if io == 0 || stop == 0 {
            unsafe {
                CloseHandle(directory);
                if io != 0 {
                    CloseHandle(io);
                }
                if stop != 0 {
                    CloseHandle(stop);
                }
            }
            bail!("cannot create the watch events: {}", std::io::Error::last_os_error());
        }
        let root = folder.to_path_buf();
        let thread = std::thread::Builder::new()
            .name("checkout-watcher".into())
            .spawn(move || run(directory, io, stop, root, changed))?;
        Ok(Box::new(Watch { stop, thread: Some(thread) }))
    }

    fn run(directory: Handle, io: Handle, stop: Handle, root: PathBuf, changed: ChangedCallback) {
        // u32-aligned, as ReadDirectoryChangesW requires DWORD alignment.
        let mut buffer = vec![0u32; BUFFER_BYTES / 4];
        let mut overlapped = Overlapped { internal: 0, internal_high: 0, offset: 0, offset_high: 0, event: io };
        loop {
            // SAFETY: the buffer and the OVERLAPPED live until the read completes or is cancelled and waited for.
            let started = unsafe {
                ResetEvent(io);
                ReadDirectoryChangesW(
                    directory,
                    buffer.as_mut_ptr().cast(),
                    BUFFER_BYTES as u32,
                    1,
                    FILTER,
                    std::ptr::null_mut(),
                    &mut overlapped,
                    std::ptr::null_mut(),
                )
            };
            if started == 0 {
                changed(None);
                break;
            }
            let handles = [io, stop];
            // SAFETY: both handles are valid events.
            let signalled = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
            let mut transferred = 0u32;
            if signalled != 0 {
                // Stopped (or the wait failed): cancel the read and wait for it to let go of the buffer.
                unsafe {
                    CancelIoEx(directory, &mut overlapped);
                    GetOverlappedResult(directory, &mut overlapped, &mut transferred, 1);
                }
                break;
            }
            // SAFETY: the read signalled completion.
            let ok = unsafe { GetOverlappedResult(directory, &mut overlapped, &mut transferred, 0) };
            if ok == 0 {
                // The folder went away or the read failed: what changed is unknown.
                changed(None);
                break;
            }
            if transferred == 0 {
                // The buffer overflowed: events were lost.
                changed(None);
                continue;
            }
            let bytes: &[u8] =
                // SAFETY: `transferred` bytes of the buffer were written by the read.
                unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), transferred as usize) };
            let mut offset = 0usize;
            loop {
                if offset + 12 > bytes.len() {
                    break;
                }
                let field = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
                let next = field(offset);
                let length = field(offset + 8);
                let start = offset + 12;
                if start + length > bytes.len() {
                    break;
                }
                let name: Vec<u16> = bytes[start..start + length]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_le_bytes(*pair))
                    .collect();
                let relative = String::from_utf16_lossy(&name);
                changed(Some(&root.join(relative)));
                if next == 0 {
                    break;
                }
                offset += next;
            }
        }
        // SAFETY: the thread owns these handles; the stop event is closed by `Watch::drop`.
        unsafe {
            CloseHandle(io);
            CloseHandle(directory);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::Path;

    use sgd_workspace::platform::{ChangedCallback, WatchHandle};

    pub fn watch(folder: &Path, _changed: ChangedCallback) -> anyhow::Result<WatchHandle> {
        anyhow::bail!("no file watcher on this system yet ({})", folder.display())
    }
}
