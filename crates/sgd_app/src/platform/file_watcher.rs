//! The checkout watch's file watcher. Port of `Desktop/Platform/FileSystemFileWatcher.cs` (C#: `FileSystemWatcher`).
//!
//! Windows: one thread per watched folder runs `ReadDirectoryChangesW` (recursive, overlapped, 64 KiB buffer) and
//! waits on the read, a stop event and a drain event; a lost buffer (overflow) reports `None`. Linux and macOS use
//! `notify_watcher` (inotify and FSEvents).
//!
//! The drain (`Watching::drain`, design note `speedup-native` 3.4): the thread hands over every read that has completed,
//! re-issuing each, until none has, and only then answers. A change made before the request either completed the
//! pending read already (its event is set) or, while no read was pending, sits in the handle's kernel buffer and
//! completes the re-issued read at once; so after the answer the callback has seen it.

use std::path::Path;

use sgd_workspace::platform::{ChangedCallback, FileWatcher, WatchHandle};

/// C#: `FileSystemFileWatcher` (the platform's `IFileWatcher`).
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

    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use anyhow::{Result, bail};
    use sgd_workspace::platform::{ChangedCallback, WatchHandle, Watching};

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
        fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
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
        /// Asks the thread to hand over what has completed (auto-reset).
        drain: Handle,
        drained: Arc<Drained>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    /// The drain requests, the last one the thread has served, and whether it has ended.
    #[derive(Default)]
    struct Drained {
        state: Mutex<DrainState>,
        changed: Condvar,
    }

    #[derive(Default)]
    struct DrainState {
        requested: u64,
        served: u64,
        ended: bool,
    }

    impl Drained {
        fn lock(&self) -> std::sync::MutexGuard<'_, DrainState> {
            self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
        }

        /// A pass begins: it serves every request made so far.
        fn begin(&self) -> u64 {
            self.lock().requested
        }

        fn finish(&self, serving: u64, running: bool) {
            let mut state = self.lock();
            state.served = state.served.max(serving);
            state.ended |= !running;
            self.changed.notify_all();
        }
    }

    impl Watching for Watch {
        fn drain(&self, timeout: Duration) -> bool {
            let deadline = std::time::Instant::now() + timeout;
            let mut state = self.drained.lock();
            state.requested += 1;
            let request = state.requested;
            // SAFETY: `drain` is a valid event handle while the watch lives.
            unsafe { SetEvent(self.drain) };
            while state.served < request && !state.ended {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    return false;
                }
                state =
                    self.drained.changed.wait_timeout(state, left).unwrap_or_else(std::sync::PoisonError::into_inner).0;
            }
            !state.ended
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            // SAFETY: `stop` is a valid event handle until it is closed below, after the thread has ended.
            unsafe { SetEvent(self.stop) };
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            unsafe {
                CloseHandle(self.stop);
                CloseHandle(self.drain);
            }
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
        // SAFETY: plain events: the read's and the stop are manual-reset, the drain request auto-reset.
        let (io, stop, drain) = unsafe {
            (
                CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null()),
                CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null()),
                CreateEventW(std::ptr::null_mut(), 0, 0, std::ptr::null()),
            )
        };
        if io == 0 || stop == 0 || drain == 0 {
            unsafe {
                CloseHandle(directory);
                for event in [io, stop, drain] {
                    if event != 0 {
                        CloseHandle(event);
                    }
                }
            }
            bail!("cannot create the watch events: {}", std::io::Error::last_os_error());
        }
        let root = folder.to_path_buf();
        let drained = Arc::new(Drained::default());
        let finished = drained.clone();
        let thread = std::thread::Builder::new()
            .name("checkout-watcher".into())
            .spawn(move || run(directory, io, stop, drain, &finished, root, changed));
        let thread = match thread {
            Ok(thread) => thread,
            Err(error) => {
                unsafe {
                    CloseHandle(directory);
                    CloseHandle(io);
                    CloseHandle(stop);
                    CloseHandle(drain);
                }
                return Err(error.into());
            }
        };
        Ok(Box::new(Watch { stop, drain, drained, thread: Some(thread) }))
    }

    /// What the completed read handed over.
    enum Read {
        /// Delivered (or lost and reported): issue the next read.
        Again,
        /// The folder went away or the read failed: the watch ends.
        Ended,
    }

    fn run(
        directory: Handle,
        io: Handle,
        stop: Handle,
        drain: Handle,
        drained: &Drained,
        root: PathBuf,
        changed: ChangedCallback,
    ) {
        // u32-aligned, as ReadDirectoryChangesW requires DWORD alignment.
        let mut buffer = vec![0u32; BUFFER_BYTES / 4];
        let mut overlapped = Overlapped { internal: 0, internal_high: 0, offset: 0, offset_high: 0, event: io };
        // Starts the next read; false when it cannot be started (reported as lost events).
        let issue = |buffer: &mut Vec<u32>, overlapped: &mut Overlapped| -> bool {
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
                    overlapped,
                    std::ptr::null_mut(),
                )
            };
            if started == 0 {
                changed(None);
            }
            started != 0
        };
        // Hands over a read that signalled completion.
        let complete = |buffer: &Vec<u32>, overlapped: &mut Overlapped| -> Read {
            let mut transferred = 0u32;
            // SAFETY: the read signalled completion.
            let ok = unsafe { GetOverlappedResult(directory, overlapped, &mut transferred, 0) };
            if ok == 0 {
                // The folder went away or the read failed: what changed is unknown.
                changed(None);
                return Read::Ended;
            }
            if transferred == 0 {
                // The buffer overflowed: events were lost.
                changed(None);
                return Read::Again;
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
            Read::Again
        };
        let mut running = issue(&mut buffer, &mut overlapped);
        while running {
            let handles = [io, stop, drain];
            // SAFETY: the three handles are valid events.
            let signalled = unsafe { WaitForMultipleObjects(3, handles.as_ptr(), 0, INFINITE) };
            match signalled {
                0 => {
                    running = matches!(complete(&buffer, &mut overlapped), Read::Again)
                        && issue(&mut buffer, &mut overlapped);
                }
                2 => {
                    // The drain: every read that has completed, until none has.
                    let serving = drained.begin();
                    // SAFETY: `io` is a valid event; a zero wait only asks.
                    while running && unsafe { WaitForSingleObject(io, 0) } == 0 {
                        running = matches!(complete(&buffer, &mut overlapped), Read::Again)
                            && issue(&mut buffer, &mut overlapped);
                    }
                    drained.finish(serving, running);
                }
                _ => {
                    // Stopped (or the wait failed): cancel the read and wait for it to let go of the buffer.
                    let mut transferred = 0u32;
                    unsafe {
                        CancelIoEx(directory, &mut overlapped);
                        GetOverlappedResult(directory, &mut overlapped, &mut transferred, 1);
                    }
                    break;
                }
            }
        }
        drained.finish(0, false);
        // SAFETY: the thread owns these handles; the stop and drain events are closed by `Watch::drop`.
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

    pub fn watch(folder: &Path, changed: ChangedCallback) -> anyhow::Result<WatchHandle> {
        super::super::notify_watcher::watch(folder, changed)
    }
}

/// T3 (design note `speedup-native`, 3.4 and section 7): the drain. A change made before `drain` is among the paths the
/// callback was given when it returns. `SGD_DRAIN_ROUNDS` sets the rounds written by this process (10,000); a tenth as
/// many are written by another process.
#[cfg(all(test, windows))]
mod tests {
    use std::collections::HashSet;
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[test]
    fn a_change_made_before_a_drain_has_reached_the_callback_when_it_returns() {
        let folder = std::env::temp_dir().join(format!("simplegit-drain-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("deep").join("er")).unwrap();
        let seen: Arc<Mutex<HashSet<PathBuf>>> = Arc::default();
        let sink = seen.clone();
        let watch = super::imp::watch(
            &folder,
            Box::new(move |path| {
                if let Some(path) = path {
                    sink.lock().unwrap().insert(path.to_path_buf());
                }
            }),
        )
        .expect("the folder is watched");
        let rounds: usize = std::env::var("SGD_DRAIN_ROUNDS").ok().and_then(|text| text.parse().ok()).unwrap_or(10_000);
        let check = |file: &PathBuf, round: usize, writer: &str| {
            assert!(watch.drain(Duration::from_secs(5)), "round {round} ({writer}): the drain did not answer");
            assert!(
                seen.lock().unwrap().contains(file),
                "round {round} ({writer}): {} was written before the drain and is not among the paths",
                file.display()
            );
        };
        for round in 0..rounds {
            let file = match round % 3 {
                0 => folder.join(format!("f{}.txt", round % 50)),
                1 => folder.join("deep").join(format!("g{}.txt", round % 50)),
                _ => folder.join("deep").join("er").join(format!("h{round}.txt")),
            };
            seen.lock().unwrap().clear();
            std::fs::write(&file, round.to_string()).unwrap();
            check(&file, round, "this process");
        }
        for round in 0..rounds / 10 {
            let file = folder.join("deep").join(format!("other{}.txt", round % 20));
            seen.lock().unwrap().clear();
            // cmd takes its command line as it is: `raw_arg`, or the quotes around the path are escaped for it
            let status = std::process::Command::new("cmd")
                .args(["/D", "/C"])
                .raw_arg(format!("\"echo {round}> \"{}\"\"", file.display()))
                .status()
                .expect("cmd runs");
            assert!(status.success(), "round {round}: cmd did not write {}", file.display());
            check(&file, round, "another process");
        }
        drop(watch);
        eprintln!(
            "EVIDENCE|drain|{rounds} writes by this process and {} by another, each among the paths when the drain \
             returned",
            rounds / 10
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// T3 end to end: the platform watcher, the checkout watch's journal and `Git::status_since`. A file created or
    /// deleted just before the status is in it, and so is a tracked file's new content: in the main checkout, and in a
    /// linked worktree (its Git directory outside the working tree). `SGD_DRAIN_ROUNDS` sets the main checkout's
    /// rounds (1,000, seconds in CI); the linked worktree gets a fifth, another process a tenth. The final gate runs it
    /// with `SGD_DRAIN_ROUNDS=10000` (about three minutes).
    #[test]
    fn a_change_made_just_before_a_status_is_in_it() {
        use sgd_workspace::platform::FileWatcher;
        use sgd_workspace::workflow::CheckoutWatch;

        use crate::views::test_support::Sandbox;
        use crate::views::test_support::common::run;

        let sandbox = Sandbox::new("drain-status");
        let main = sandbox.repository("main", &[("a.txt", "one\n"), ("deep/b.txt", "two\n")]);
        let linked = sandbox.path(&["linked"]);
        run(&main, &["worktree", "add", "-b", "side", &linked.to_string_lossy()]);
        let rounds: usize = std::env::var("SGD_DRAIN_ROUNDS").ok().and_then(|text| text.parse().ok()).unwrap_or(1_000);
        let git = sgd_core::Git::native(Vec::new());
        let watcher: Arc<dyn FileWatcher> = Arc::new(super::PlatformFileWatcher);
        let mut evidence = Vec::new();
        for (checkout, rounds, others) in [(&main, rounds, rounds / 10), (&linked, rounds / 5, rounds / 50)] {
            let location = git.open(checkout).expect("the checkout opens");
            let watch = CheckoutWatch::new(Some(watcher.clone()));
            watch.watch(&location);
            let started = std::time::Instant::now();
            while !watch.is_watching(&location) {
                assert!(started.elapsed() < Duration::from_secs(10), "the watch did not start");
                std::thread::sleep(Duration::from_millis(5));
            }
            let mut position = watch.sequence();
            let status = |position: &mut u64| {
                let journal = watch.journal_since(&location, *position);
                *position = journal.now;
                let status = git.status_since(&location, &journal).expect("the status reads");
                (status, git.last_route("status"))
            };
            status(&mut position);
            let mut incremental = 0;
            for round in 0..rounds + others {
                let by_other = round >= rounds;
                let (path, expected) = match round % 3 {
                    // a new or a removed untracked file, by turns
                    0 | 1 => {
                        let path = format!("{}/n{}.txt", if round % 3 == 0 { "deep" } else { "new" }, round % 40);
                        let present = checkout.join(&path).exists();
                        (path, if present { None } else { Some('?') })
                    }
                    // the tracked file's content, changed and back (different sizes)
                    _ => {
                        let changed = std::fs::read_to_string(checkout.join("a.txt")).unwrap() == "one\n";
                        ("a.txt".to_string(), changed.then_some('M'))
                    }
                };
                // backslashes: cmd's `del` reads a `/` as a switch
                let file = checkout.join(path.replace('/', "\\"));
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                let content = if path == "a.txt" && expected.is_none() { "one\n" } else { "changed content\n" };
                if by_other {
                    // cmd takes its command line as it is: `raw_arg`, or the quotes around the path are escaped for it
                    let command = match expected {
                        None if path != "a.txt" => format!("\"del \"{}\"\"", file.display()),
                        _ if path == "a.txt" && expected.is_none() => format!("\"echo one> \"{}\"\"", file.display()),
                        _ => format!("\"echo changed content> \"{}\"\"", file.display()),
                    };
                    let done = std::process::Command::new("cmd")
                        .args(["/D", "/C"])
                        .raw_arg(command)
                        .status()
                        .expect("cmd runs");
                    assert!(done.success(), "round {round}: cmd did not change {path}");
                } else if expected.is_none() && path != "a.txt" {
                    std::fs::remove_file(&file).unwrap();
                } else {
                    std::fs::write(&file, content).unwrap();
                }
                let (read, route) = status(&mut position);
                incremental += usize::from(route == Some("incremental"));
                let row = read.changes.iter().find(|change| change.path == path);
                let code = row.map(|change| if change.is_untracked { '?' } else { change.worktree_code });
                // cmd's echo writes "one\r\n": a different size, so a.txt then shows as modified as well
                let expected = if by_other && path == "a.txt" { Some('M') } else { expected };
                assert_eq!(
                    code,
                    expected,
                    "{} round {round} ({}): {path} right after the change; rows {:?}",
                    checkout.display(),
                    if by_other { "another process" } else { "this process" },
                    read.changes.iter().map(|change| &change.path).collect::<Vec<_>>()
                );
                if by_other && path == "a.txt" {
                    // back to the committed content, by this process, so the next round starts from it
                    std::fs::write(&file, "one\n").unwrap();
                    status(&mut position);
                }
            }
            assert!(
                incremental * 10 >= (rounds + others) * 9,
                "{}: only {incremental} of {} statuses read just the journal's paths",
                checkout.display(),
                rounds + others
            );
            evidence
                .push(format!("{} rounds ({others} by another process), {incremental} incremental", rounds + others));
            watch.stop();
        }
        eprintln!("EVIDENCE|drain status|main checkout {}; linked worktree {}", evidence[0], evidence[1]);
    }
}
