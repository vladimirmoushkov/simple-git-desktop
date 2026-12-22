//! The checkout watch's file watcher. Port of `Desktop/Platform/FileSystemFileWatcher.cs` (C#: `FileSystemWatcher`).
//!
//! Windows: one thread serves every folder of a checkout (`watch_all`; design note `speedup-native`, decision 3). Each
//! folder has a `ReadDirectoryChangesW` read (recursive, overlapped, 64 KiB buffer); the thread waits on all of them, a
//! stop event and a drain event. A lost buffer (overflow) reports `None`; a folder whose read fails (it went away) also
//! reports `None` and is no longer watched, and from then on the watch's drain answers false and the watch is not whole.
//! Linux and macOS use `notify_watcher` (inotify and FSEvents), a watch per folder.
//!
//! A watch has begun only when every folder's first read is with the system: Windows keeps a folder's changes from its
//! handle's first read on, and reports nothing from before it.
//!
//! The drain (`Watching::drain`, design note `speedup-native` 3.4): the thread hands over every read that has completed,
//! re-issuing each, until none has, and only then answers. A change made before the request either completed the
//! pending read already (its event is set) or, while no read was pending, sits in the handle's kernel buffer and
//! completes the re-issued read at once; so after the answer the callback has seen it. One thread for all the folders
//! makes one drain request cover them all.

use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;

use sgd_workspace::platform::{ChangedCallback, FileWatcher, WatchHandle};

/// C#: `FileSystemFileWatcher` (the platform's `IFileWatcher`).
pub struct PlatformFileWatcher;

impl FileWatcher for PlatformFileWatcher {
    fn watch(&self, folder: &Path, changed: ChangedCallback) -> anyhow::Result<WatchHandle> {
        imp::watch(folder, changed)
    }

    #[cfg(windows)]
    fn watch_all(&self, folders: Vec<(PathBuf, ChangedCallback)>) -> (WatchHandle, Vec<anyhow::Result<()>>) {
        imp::watch_all(folders)
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use anyhow::{Result, anyhow, bail};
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
    /// `WaitForMultipleObjects` takes at most 64 handles: the stop, the drain and 62 folders.
    const MOST_FOLDERS: usize = 62;

    /// Stops the thread and closes its handles when dropped.
    struct Watch {
        stop: Handle,
        /// Asks the thread to hand over what has completed (auto-reset).
        drain: Handle,
        drained: Arc<Drained>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    /// The drain requests, the last one the thread has served, and whether the watch can no longer answer one (the
    /// thread ended, or a folder's watch did).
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

        fn finish(&self, serving: u64, whole: bool) {
            let mut state = self.lock();
            state.served = state.served.max(serving);
            state.ended |= !whole;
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

        fn is_whole(&self) -> bool {
            !self.drained.lock().ended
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

    /// One watched folder: its handle, its read's event, and the buffer and OVERLAPPED the system writes while a read
    /// is pending (both on the heap, so they stay where they are when the folder moves). Dropping it cancels a pending
    /// read, waits until the system lets go of them, and closes the handles.
    struct Folder {
        directory: Handle,
        io: Handle,
        root: PathBuf,
        changed: ChangedCallback,
        buffer: Vec<u32>,
        overlapped: Box<Overlapped>,
        pending: bool,
    }

    impl Folder {
        fn open(root: PathBuf, changed: ChangedCallback) -> Result<Folder> {
            let wide: Vec<u16> = root.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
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
                bail!("cannot open {} for watching: {}", root.display(), std::io::Error::last_os_error());
            }
            // SAFETY: a plain manual-reset event for the read.
            let io = unsafe { CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null()) };
            if io == 0 {
                let error = std::io::Error::last_os_error();
                // SAFETY: opened above and not used elsewhere.
                unsafe { CloseHandle(directory) };
                bail!("cannot create the watch event for {}: {error}", root.display());
            }
            Ok(Folder {
                directory,
                io,
                root,
                changed,
                // u32-aligned, as ReadDirectoryChangesW requires DWORD alignment.
                buffer: vec![0u32; BUFFER_BYTES / 4],
                overlapped: Box::new(Overlapped {
                    internal: 0,
                    internal_high: 0,
                    offset: 0,
                    offset_high: 0,
                    event: io,
                }),
                pending: false,
            })
        }

        /// Starts the next read; false when it cannot be started (reported as lost events).
        fn issue(&mut self) -> bool {
            // SAFETY: the buffer and the OVERLAPPED live until the read completes or is cancelled and waited for
            // (`Drop`).
            let started = unsafe {
                ResetEvent(self.io);
                ReadDirectoryChangesW(
                    self.directory,
                    self.buffer.as_mut_ptr().cast(),
                    BUFFER_BYTES as u32,
                    1,
                    FILTER,
                    std::ptr::null_mut(),
                    &mut *self.overlapped,
                    std::ptr::null_mut(),
                )
            };
            self.pending = started != 0;
            if !self.pending {
                (self.changed)(None);
            }
            self.pending
        }

        /// Whether the pending read has completed (a zero wait only asks).
        fn completed(&self) -> bool {
            // SAFETY: `io` is a valid event while the folder lives.
            self.pending && unsafe { WaitForSingleObject(self.io, 0) } == 0
        }

        /// Hands over the read that completed and issues the next; false when the folder's watch ended (the folder
        /// went away or a read failed: reported as lost events).
        fn complete(&mut self) -> bool {
            let mut transferred = 0u32;
            // SAFETY: the read signalled completion.
            let ok = unsafe { GetOverlappedResult(self.directory, &mut *self.overlapped, &mut transferred, 0) };
            self.pending = false;
            if ok == 0 {
                (self.changed)(None);
                return false;
            }
            if transferred != 0 {
                self.deliver(transferred as usize);
                #[cfg(test)]
                super::tests::reached(super::tests::Point::BetweenReads, &self.root);
                return self.issue();
            }
            // The buffer overflowed: events were lost. Reported once the next read is with the system, so whatever
            // happened before that read counts as lost too.
            #[cfg(test)]
            super::tests::reached(super::tests::Point::AfterLostEvents, &self.root);
            let issued = self.issue();
            if issued {
                (self.changed)(None);
            }
            issued
        }

        fn deliver(&self, transferred: usize) {
            let bytes: &[u8] =
                // SAFETY: `transferred` bytes of the buffer were written by the read.
                unsafe { std::slice::from_raw_parts(self.buffer.as_ptr().cast::<u8>(), transferred) };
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
                (self.changed)(Some(&self.root.join(relative)));
                if next == 0 {
                    break;
                }
                offset += next;
            }
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            // SAFETY: the handles are this folder's; a pending read is cancelled and waited for before the buffer and
            // the OVERLAPPED are freed.
            unsafe {
                if self.pending {
                    let mut transferred = 0u32;
                    CancelIoEx(self.directory, &mut *self.overlapped);
                    GetOverlappedResult(self.directory, &mut *self.overlapped, &mut transferred, 1);
                }
                CloseHandle(self.io);
                CloseHandle(self.directory);
            }
        }
    }

    pub fn watch(folder: &Path, changed: ChangedCallback) -> Result<WatchHandle> {
        let (watch, results) = watch_all(vec![(folder.to_path_buf(), changed)]);
        results.into_iter().next().unwrap_or_else(|| Err(anyhow!("nothing was watched")))?;
        Ok(watch)
    }

    /// Every folder on one thread. A folder that cannot be watched has its error in the list and the others are
    /// watched. When the one thread cannot start, each folder gets a thread of its own and the watch has no drain: the
    /// checkout is watched, and every status of it is a full read (decision 3).
    pub fn watch_all(folders: Vec<(PathBuf, ChangedCallback)>) -> (WatchHandle, Vec<Result<()>>) {
        let mut results = Vec::new();
        let mut opened = Vec::new();
        // the place in `results` of each folder in `opened`
        let mut places = Vec::new();
        for (root, changed) in folders {
            results.push(Folder::open(root, changed).map(|folder| {
                places.push(results.len());
                opened.push(folder);
            }));
        }
        if opened.is_empty() {
            return (Box::new(()), results);
        }
        let (opened, why) = match serve(opened) {
            Ok((watch, started)) => {
                for (place, started) in places.into_iter().zip(started) {
                    results[place] = started;
                }
                return (Box::new(watch), results);
            }
            Err(refused) => refused,
        };
        log::warn!("one watcher thread for the checkout did not start ({why:#}); a thread for each folder");
        let mut watches = Vec::new();
        for (place, folder) in places.into_iter().zip(opened) {
            results[place] = match serve(vec![folder]) {
                Ok((watch, started)) => {
                    watches.push(watch);
                    started.into_iter().collect()
                }
                Err((_, error)) => Err(error),
            };
        }
        (Box::new(Separate { watches }), results)
    }

    /// The fallback's watches, a thread for each folder: they stop when dropped and have no drain (the default).
    struct Separate {
        watches: Vec<Watch>,
    }

    impl Watching for Separate {
        fn is_whole(&self) -> bool {
            self.watches.iter().all(Watching::is_whole)
        }
    }

    /// The running thread's watch, and for each folder whether its first read started.
    type Served = (Watch, Vec<Result<()>>);
    /// The folders of a thread that did not start, and why.
    type Refused = (Vec<Folder>, anyhow::Error);

    /// Starts the thread that serves `folders` and waits until each folder's first read is with the system: Windows
    /// keeps a folder's changes only from its handle's first read on, so a change made before it is never reported, and
    /// a drain could not know of it. The list says which folders' first read started. When the thread does not start,
    /// the folders come back with the reason.
    fn serve(folders: Vec<Folder>) -> std::result::Result<Served, Refused> {
        #[cfg(test)]
        if super::tests::refuse_a_thread() {
            return Err((folders, anyhow!("a test refuses the thread")));
        }
        if folders.len() > MOST_FOLDERS {
            return Err((folders, anyhow!("one thread serves at most {MOST_FOLDERS} folders")));
        }
        // SAFETY: plain events: the stop is manual-reset, the drain request auto-reset.
        let (stop, drain) = unsafe {
            (
                CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null()),
                CreateEventW(std::ptr::null_mut(), 0, 0, std::ptr::null()),
            )
        };
        let close = || {
            for event in [stop, drain].into_iter().filter(|event| *event != 0) {
                // SAFETY: created above; no thread uses them.
                unsafe { CloseHandle(event) };
            }
        };
        if stop == 0 || drain == 0 {
            let error = std::io::Error::last_os_error();
            close();
            return Err((folders, anyhow!("cannot create the watch events: {error}")));
        }
        let drained = Arc::new(Drained::default());
        let finished = drained.clone();
        // The folders follow once the thread runs, so they are still here when it does not start. The reads are issued
        // by the thread that serves them: Windows cancels a thread's reads when the thread ends.
        let (give, take) = std::sync::mpsc::channel::<Vec<Folder>>();
        let (report, started) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new().name("checkout-watcher".into()).spawn(move || {
            if let Ok(folders) = take.recv() {
                run(folders, stop, drain, &finished, &report);
            }
        });
        let thread = match thread {
            Ok(thread) => thread,
            Err(error) => {
                close();
                return Err((folders, anyhow!("cannot start the watcher thread: {error}")));
            }
        };
        let count = folders.len();
        let _ = give.send(folders);
        let watch = Watch { stop, drain, drained, thread: Some(thread) };
        // (no answer: the thread ended with a panic, and nothing is watched)
        let started = started.recv().unwrap_or_else(|_| vec![false; count]);
        let started = started
            .into_iter()
            .map(|started| if started { Ok(()) } else { Err(anyhow!("cannot start reading the folder's changes")) })
            .collect();
        Ok((watch, started))
    }

    /// The thread: starts every folder's first read, reports which started, then serves them until the stop.
    fn run(
        mut folders: Vec<Folder>,
        stop: Handle,
        drain: Handle,
        drained: &Drained,
        report: &std::sync::mpsc::Sender<Vec<bool>>,
    ) {
        // Whether every folder is still watched: once one is not, a drain can no longer vouch for the checkout.
        let mut whole = true;
        #[cfg(test)]
        folders.iter().for_each(|folder| super::tests::reached(super::tests::Point::BeforeTheFirstRead, &folder.root));
        let started: Vec<bool> = folders.iter_mut().map(Folder::issue).collect();
        folders.retain(|folder| folder.pending);
        if folders.len() < started.len() {
            lose(&mut whole, drained);
        }
        let _ = report.send(started);
        // SAFETY: `stop` is a valid event while the thread runs (`Watch::drop` closes it after the join).
        let stopped = || unsafe { WaitForSingleObject(stop, 0) } == 0;
        loop {
            let mut handles = vec![stop, drain];
            handles.extend(folders.iter().map(|folder| folder.io));
            // SAFETY: every handle is a valid event.
            let signalled = unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, INFINITE) };
            match signalled {
                1 => {
                    // The drain: every read that has completed, until none has (or the watch stops).
                    let serving = drained.begin();
                    while !stopped() {
                        let (any, ended) = service(&mut folders);
                        if ended {
                            lose(&mut whole, drained);
                        }
                        if !any {
                            break;
                        }
                    }
                    drained.finish(serving, whole);
                }
                folder if (2..handles.len() as u32).contains(&folder) => {
                    // One pass over every folder, so a busy folder does not keep the others waiting.
                    if service(&mut folders).1 {
                        lose(&mut whole, drained);
                    }
                }
                // Stopped (or the wait failed): dropping the folders cancels their reads.
                _ => break,
            }
        }
        drained.finish(0, false);
        drop(folders);
    }

    /// A folder is no longer watched: from now on a drain answers false.
    fn lose(whole: &mut bool, drained: &Drained) {
        if *whole {
            *whole = false;
            drained.finish(0, false);
        }
    }

    /// Hands over every read that has completed and issues the next; a folder whose watch ended leaves the list.
    /// Whether any read had completed, and whether a folder's watch ended.
    fn service(folders: &mut Vec<Folder>) -> (bool, bool) {
        let before = folders.len();
        let mut any = false;
        folders.retain_mut(|folder| {
            if !folder.completed() {
                return true;
            }
            any = true;
            folder.complete()
        });
        (any, folders.len() < before)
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

    thread_local! {
        /// How many of this thread's next watcher threads do not start.
        static REFUSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// Asked before each watcher thread is started.
    pub(super) fn refuse_a_thread() -> bool {
        REFUSED.with(|left| {
            let refused = left.get() > 0;
            left.set(left.get().saturating_sub(1));
            refused
        })
    }

    /// Where a watcher thread can be held.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Point {
        /// The thread runs and no read was issued yet.
        BeforeTheFirstRead,
        /// A read was handed over and the next one is not issued yet.
        BetweenReads,
        /// A read came back with its events lost and the next one is not issued yet.
        AfterLostEvents,
    }

    /// A folder's watcher thread held once at a point: it says it is there, then waits to be let go.
    struct Hold {
        root: PathBuf,
        point: Point,
        arrived: std::sync::mpsc::Sender<()>,
        go: std::sync::mpsc::Receiver<()>,
    }

    static HOLDS: Mutex<Vec<Hold>> = Mutex::new(Vec::new());

    /// Called by the watcher threads at each point.
    pub(super) fn reached(point: Point, root: &std::path::Path) {
        let mut holds = HOLDS.lock().unwrap();
        let Some(at) = holds.iter().position(|hold| hold.point == point && hold.root == root) else { return };
        let hold = holds.remove(at);
        drop(holds);
        let _ = hold.arrived.send(());
        // (a test that ended drops its side, which lets the thread go)
        let _ = hold.go.recv();
    }

    /// The next time the thread of `root` is at `point`, it is held: the first of the pair waits for that, the second
    /// lets it go.
    fn hold(root: &std::path::Path, point: Point) -> (Box<dyn Fn()>, std::sync::mpsc::Sender<()>) {
        let (arrived, at) = std::sync::mpsc::channel();
        let (go, wait) = std::sync::mpsc::channel();
        HOLDS.lock().unwrap().push(Hold { root: root.to_path_buf(), point, arrived, go: wait });
        let arrived = move || at.recv_timeout(Duration::from_secs(30)).expect("the watcher thread came to the point");
        (Box::new(arrived), go)
    }

    /// A callback that adds each path to `seen`.
    fn sink(seen: &Arc<Mutex<HashSet<PathBuf>>>) -> sgd_workspace::platform::ChangedCallback {
        let seen = seen.clone();
        Box::new(move |path| {
            if let Some(path) = path {
                seen.lock().unwrap().insert(path.to_path_buf());
            }
        })
    }

    /// The watch counts from the moment `watch` returns: a file written right after it is among the paths of the first
    /// drain. 100 watches, each new (the change that is lost when the first read is issued too late is the first one).
    #[test]
    fn a_change_made_right_after_the_watch_began_is_among_the_first_paths() {
        let folder = std::env::temp_dir().join(format!("simplegit-drain-first-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut lost = Vec::new();
        for round in 0..100 {
            let seen: Arc<Mutex<HashSet<PathBuf>>> = Arc::default();
            let file = folder.join(format!("f{round}.txt"));
            let watch = super::imp::watch(&folder, sink(&seen)).expect("the folder is watched");
            std::fs::write(&file, "x").unwrap();
            assert!(watch.drain(Duration::from_secs(5)), "round {round}: the drain did not answer");
            if !seen.lock().unwrap().contains(&file) {
                lost.push(round);
            }
        }
        let _ = std::fs::remove_dir_all(&folder);
        assert!(lost.is_empty(), "{} of 100 first changes were lost: rounds {lost:?}", lost.len());
    }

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

    /// Decision 3 (design note `speedup-native`): one thread serves every folder of a checkout. A folder that cannot be
    /// opened is reported and the others are watched; one drain hands over what each folder's system queue holds, also
    /// while another program keeps one of them busy; the dropped handle stops them all. `SGD_DRAIN_ROUNDS` sets the
    /// rounds (500).
    #[test]
    fn one_drain_hands_over_the_changes_of_every_folder() {
        let base = std::env::temp_dir().join(format!("simplegit-drain-all-{}", std::process::id()));
        let (tree, git) = (base.join("tree"), base.join("git"));
        std::fs::create_dir_all(tree.join("deep")).unwrap();
        std::fs::create_dir_all(&git).unwrap();
        let seen: Arc<Mutex<HashSet<PathBuf>>> = Arc::default();
        let (watch, results) = super::imp::watch_all(vec![
            (tree.clone(), sink(&seen)),
            (base.join("missing"), sink(&seen)),
            (git.clone(), sink(&seen)),
        ]);
        let watched: Vec<bool> = results.iter().map(Result::is_ok).collect();
        assert_eq!(watched, [true, false, true], "{results:?}");
        let rounds: usize = std::env::var("SGD_DRAIN_ROUNDS").ok().and_then(|text| text.parse().ok()).unwrap_or(500);
        let busy = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut noise = None;
        for round in 0..rounds {
            if round == rounds / 2 {
                let (busy, folder) = (busy.clone(), git.clone());
                noise = Some(std::thread::spawn(move || {
                    let mut n = 0;
                    while busy.load(std::sync::atomic::Ordering::SeqCst) {
                        std::fs::write(folder.join(format!("noise{}.txt", n % 7)), n.to_string()).unwrap();
                        n += 1;
                        // slow enough that the folder's buffer does not overflow (its events would be lost)
                        std::thread::sleep(Duration::from_micros(200));
                    }
                }));
            }
            let mut files =
                [tree.join("deep").join(format!("a{}.txt", round % 20)), git.join(format!("b{}.txt", round % 20))];
            // the last change before the drain is in either folder by turns
            files.rotate_left(round % 2);
            seen.lock().unwrap().clear();
            for file in &files {
                std::fs::write(file, round.to_string()).unwrap();
            }
            assert!(watch.drain(Duration::from_secs(5)), "round {round}: the drain did not answer");
            let seen = seen.lock().unwrap();
            assert!(files.iter().all(|file| seen.contains(file)), "round {round}: {seen:?}");
        }
        busy.store(false, std::sync::atomic::Ordering::SeqCst);
        noise.expect("the noise ran").join().unwrap();
        drop(watch);
        seen.lock().unwrap().clear();
        std::fs::write(tree.join("after.txt"), "x").unwrap();
        std::fs::write(git.join("after.txt"), "x").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(seen.lock().unwrap().is_empty(), "the stopped watch reported {:?}", seen.lock().unwrap());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Decision 3's fallback: when the one thread does not start, each folder has a thread of its own. Changes are
    /// still reported, and the drain says no, so every status is a full read. When no thread starts, no folder counts
    /// as watched.
    #[test]
    fn without_the_one_thread_each_folder_is_watched_alone_and_nothing_drains() {
        let base = std::env::temp_dir().join(format!("simplegit-drain-alone-{}", std::process::id()));
        let (tree, git) = (base.join("tree"), base.join("git"));
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::create_dir_all(&git).unwrap();
        let seen: Arc<Mutex<HashSet<PathBuf>>> = Arc::default();
        let folders =
            || vec![(tree.clone(), sink(&seen)), (base.join("missing"), sink(&seen)), (git.clone(), sink(&seen))];
        REFUSED.with(|left| left.set(1));
        let (watch, results) = super::imp::watch_all(folders());
        let watched: Vec<bool> = results.iter().map(Result::is_ok).collect();
        assert_eq!(watched, [true, false, true], "{results:?}");
        let files = [tree.join("a.txt"), git.join("b.txt")];
        for file in &files {
            std::fs::write(file, "x").unwrap();
        }
        let started = std::time::Instant::now();
        while !files.iter().all(|file| seen.lock().unwrap().contains(file)) {
            assert!(started.elapsed() < Duration::from_secs(10), "only {:?} was reported", seen.lock().unwrap());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!watch.drain(Duration::from_secs(5)), "the separate watches promised a drain");
        drop(watch);
        REFUSED.with(|left| left.set(3));
        let (watch, results) = super::imp::watch_all(folders());
        assert!(results.iter().all(Result::is_err), "{results:?}");
        assert!(!watch.drain(Duration::from_secs(5)));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The moments in which no read is with the system: before the first one, between a read and the next, and after a
    /// buffer whose events were lost. The thread is held there, a status is read, a file changes, the thread goes on:
    /// the next status has the change.
    #[test]
    fn a_change_made_while_no_read_is_pending_is_in_the_next_status() {
        use sgd_workspace::platform::FileWatcher;
        use sgd_workspace::workflow::CheckoutWatch;

        use crate::views::test_support::Sandbox;

        let sandbox = Sandbox::new("drain-gaps");
        let git = sgd_core::Git::native(Vec::new());
        let watcher: Arc<dyn FileWatcher> = Arc::new(super::PlatformFileWatcher);
        let mut wrong = Vec::new();
        for point in [Point::BeforeTheFirstRead, Point::BetweenReads, Point::AfterLostEvents] {
            let checkout = sandbox.repository(&format!("{point:?}"), &[("a.txt", "one\n"), ("b.txt", "two\n")]);
            let location = git.open(&checkout).expect("the checkout opens");
            // the folder as the watch spells it
            let root = CheckoutWatch::roots(&location)[0].folder.clone();
            let root = std::path::Path::new(&root);
            let watch = CheckoutWatch::new(Some(watcher.clone()));
            let watching = |limit: Duration| {
                let started = std::time::Instant::now();
                while !watch.is_watching(&location) && started.elapsed() < limit {
                    std::thread::sleep(Duration::from_millis(5));
                }
                watch.is_watching(&location)
            };
            let mut position = watch.sequence();
            let status = |position: &mut u64| {
                let journal = watch.journal_since(&location, *position);
                *position = journal.now;
                let status = git.status_since(&location, &journal).expect("the status reads");
                let paths: Vec<String> = status.changes.into_iter().map(|change| change.path).collect();
                (paths, git.last_route("status").unwrap_or("none"))
            };
            let go = if point == Point::BeforeTheFirstRead {
                let (arrived, go) = hold(root, point);
                watch.watch(&location);
                arrived();
                // (a watch that says it began although nothing is watched yet says so at once)
                if watching(Duration::from_millis(500)) {
                    wrong.push(format!("{point:?}: the checkout counts as watched before the first read"));
                }
                go
            } else {
                watch.watch(&location);
                assert!(watching(Duration::from_secs(10)), "the watch did not start");
                status(&mut position);
                let (arrived, mut go) = hold(root, Point::BetweenReads);
                std::fs::write(checkout.join("b.txt"), "two, changed\n").unwrap();
                arrived();
                if point == Point::AfterLostEvents {
                    // more than the system's buffer (64 KiB) holds while no read takes it
                    let (lost, go_on) = hold(root, point);
                    std::fs::create_dir_all(checkout.join("flood")).unwrap();
                    for n in 0..1_500 {
                        std::fs::write(checkout.join("flood").join(format!("{}{n}", "x".repeat(60))), "").unwrap();
                    }
                    let _ = go.send(());
                    go = go_on;
                    lost();
                }
                go
            };
            let (before, first) = status(&mut position);
            assert!(!before.iter().any(|path| path == "a.txt"), "{point:?}: {before:?}");
            std::fs::write(checkout.join("a.txt"), "one, changed in the gap\n").unwrap();
            let _ = go.send(());
            assert!(watching(Duration::from_secs(10)), "{point:?}: the watch did not go on");
            let (after, second) = status(&mut position);
            if !after.iter().any(|path| path == "a.txt") {
                wrong.push(format!("{point:?}: the change is not in the next status (read {second})"));
            }
            // and the watch still answers: the next change alone is read
            std::fs::write(checkout.join("c.txt"), "new\n").unwrap();
            let (last, third) = status(&mut position);
            assert!(last.iter().any(|path| path == "c.txt"), "{point:?}: {last:?}");
            assert_eq!(third, "incremental", "{point:?}");
            eprintln!("EVIDENCE|drain gaps|{point:?}: statuses read {first}, {second}, {third}");
            watch.stop();
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// A watched folder that goes away: the checkout no longer counts as watched, so every activation reads it again.
    #[test]
    fn a_checkout_whose_folder_went_away_no_longer_counts_as_watched() {
        use sgd_workspace::platform::FileWatcher;
        use sgd_workspace::workflow::CheckoutWatch;

        let base = std::env::temp_dir().join(format!("simplegit-drain-gone-{}", std::process::id()));
        let (tree, git) = (base.join("tree"), base.join("git"));
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::create_dir_all(&git).unwrap();
        let location = sgd_core::RepositoryLocation {
            common_directory: git.clone(),
            git_directory: git.clone(),
            worktree_path: Some(tree.clone()),
            is_bare: false,
        };
        let watcher: Arc<dyn FileWatcher> = Arc::new(super::PlatformFileWatcher);
        let watch = CheckoutWatch::new(Some(watcher));
        watch.watch(&location);
        let becomes = |wanted: bool| {
            let started = std::time::Instant::now();
            while watch.is_watching(&location) != wanted {
                assert!(started.elapsed() < Duration::from_secs(10), "is_watching did not become {wanted}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        becomes(true);
        std::fs::remove_dir(&git).unwrap();
        becomes(false);
        assert!(watch.journal_since(&location, watch.sequence()).paths.is_none());
        watch.stop();
        let _ = std::fs::remove_dir_all(&base);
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
