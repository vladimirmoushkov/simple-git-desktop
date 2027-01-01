//! What is flushed to the disk, and how. libgit2 asks for each file it writes (third_party/libgit2-sys/README.md, patch
//! 34), and the engine's own files ask here too, so the rules are in one place:
//!
//! - what `core.fsync` asks for is flushed, in the way `core.fsyncMethod` says, as Git does; without them Git's own
//!   default for the system counts (`FSYNC_COMPONENTS_PLATFORM_DEFAULT`): packs with their indexes everywhere, on Windows
//!   loose objects too;
//! - how is Git's default too, except on Windows: Git flushes each loose object there by itself (2.56.1 counts 1,043 full
//!   flushes for a stash of 1,000 files in 40 folders). Here those of one write are written out one by one, and one full
//!   flush follows before anything names them ([`Method::Batch`]);
//! - more than that is flushed where a power cut would leave something Git cannot read, or lose work: see [`wanted`] and
//!   [`Own`].
//!
//! The rules are a thread's. A write starts with the defaults ([`enter`]) and takes the repository's settings when it opens
//! the repository ([`read`]). A thread that nobody told anything has the defaults, which leave nothing out.

use super::core_fsync::{LOOSE_OBJECTS_UNASKED, Part, Wishes};
use crate::config_value::{self, Choose, Read};
use anyhow::Result;
use git2::Config;
use std::cell::Cell;
use std::ffi::c_int;
use std::path::PathBuf;

/// The parts of `core.fsync` that this engine writes (it makes no commit-graph and no object map of its own).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Asked {
    loose_object: bool,
    pack: bool,
    index: bool,
    reference: bool,
}

/// `core.fsyncMethod`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Method {
    /// Each file is on the disk when its flush returns.
    Fsync,
    /// The file is handed to the drive, which may still hold it in its own memory.
    WriteoutOnly,
    /// Loose objects are handed to the drive, and one flush follows for all of them; the rest is as [`Method::Fsync`].
    Batch,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Rules {
    asked: Asked,
    method: Method,
    /// References are flushed unasked: an empty branch file after a power cut is worse than a move that was lost.
    references: bool,
}

/// What counts where nothing is set, on each system: what Git does (`native_flush_rules`), but for the method on Windows, which
/// is `fsync` with Git.
const DEFAULT: Rules = Rules {
    asked: Asked { loose_object: cfg!(windows), pack: true, index: false, reference: false },
    method: if cfg!(windows) {
        Method::Batch
    } else if cfg!(target_vendor = "apple") {
        Method::WriteoutOnly
    } else {
        Method::Fsync
    },
    references: true,
};

thread_local! {
    static RULES: Cell<Rules> = const { Cell::new(DEFAULT) };
    static NOTHING: Cell<bool> = const { Cell::new(false) };
    static BATCH: Cell<bool> = const { Cell::new(false) };
}

/// What the settings say, from the system's defaults on.
fn rules_of(config: &Config) -> Read<Rules> {
    let mut rules = DEFAULT;
    let loose_objects = config_value::flag(config, "core.fsyncobjectfiles")?;
    // (of several values the last one counts, and it begins with the defaults too)
    for value in config_value::all(config, "core.fsync")? {
        let wishes = Wishes::of(value.text()?, loose_objects.unwrap_or(LOOSE_OBJECTS_UNASKED));
        rules.asked = Asked {
            loose_object: wishes.include(Part::LooseObject),
            // (a pack and its index are one step here)
            pack: wishes.include(Part::Pack) || wishes.include(Part::PackMetadata),
            index: wishes.include(Part::Index),
            reference: wishes.include(Part::Reference),
        };
    }
    for method in config_value::all(config, "core.fsyncmethod")? {
        rules.method = match method.text()? {
            "fsync" => Method::Fsync,
            "writeout-only" => Method::WriteoutOnly,
            "batch" => Method::Batch,
            // (Git warns and keeps what it had)
            _ => rules.method,
        };
    }
    if loose_objects == Some(true) {
        rules.asked.loose_object = true;
    }
    Ok(rules)
}

/// The repository's settings count for this thread from here on, until the write ends ([`enter`]).
pub(crate) fn read(config: &Config, operation: &str) -> Result<()> {
    RULES.set(rules_of(config).unsupported(operation)?);
    Ok(())
}

/// From here on, until the write ends, references are flushed only when `core.fsync` asks for them: those of a fetch,
/// which can be fetched again.
pub(crate) fn references_as_git() {
    RULES.set(Rules { references: false, ..RULES.get() });
}

/// The same while it lives, for `ORIG_HEAD`.
pub(crate) fn orig_head() -> Scope {
    let before = Scope(RULES.get());
    references_as_git();
    before
}

/// The defaults for the time of one write; what was there before comes back with the drop.
pub(crate) struct Scope(Rules);

pub(crate) fn enter() -> Scope {
    Scope(RULES.replace(DEFAULT))
}

impl Drop for Scope {
    fn drop(&mut self) {
        RULES.set(self.0);
    }
}

// ------------------------------------------------------------------------------------------ what libgit2 asks

/// The bits and the numbers of libgit2's util/posix.h.
const FILE: c_int = 1 << 0;
const FOLDER: c_int = 1 << 1;
const WRITEOUT: c_int = 1 << 2;

/// The file, in the way `core.fsyncMethod` says.
fn as_asked(rules: Rules) -> c_int {
    if rules.method == Method::WriteoutOnly { FILE | WRITEOUT } else { FILE }
}

const OBJECT: c_int = 1;
const PACK_FILE: c_int = 2;
const REFERENCE_FILE: c_int = 3;
const REFLOG: c_int = 4;
const INDEX_FILE: c_int = 5;
const TABLE: c_int = 6;

/// (Called by libgit2 on any thread. It reads the thread's own rules, takes no lock while no test records, and cannot fail;
/// a thread that is ending has the defaults.)
extern "C" fn wanted(kind: c_int) -> c_int {
    let rules = RULES.try_with(Cell::get).unwrap_or(DEFAULT);
    let told = |what: &'static std::thread::LocalKey<Cell<bool>>| what.try_with(Cell::get).unwrap_or(false);
    let how = match kind {
        _ if told(&NOTHING) => 0,
        OBJECT if told(&BATCH) => {
            WRITTEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            FILE | WRITEOUT
        }
        INDEX_FILE if !rules.asked.index => 0,
        REFERENCE_FILE if !rules.references && !rules.asked.reference => 0,
        // (Git never flushes a reflog, and no folder either)
        REFLOG => 0,
        // (a table cut short makes every reference unreadable, not one: always flushed, those of a fetch too. The list of the
        // tables is written and flushed after them and renamed last, in the same folder)
        INDEX_FILE | REFERENCE_FILE | TABLE => as_asked(rules),
        _ => as_asked(rules) | FOLDER,
    };
    if how != 0 {
        note(match kind {
            OBJECT => "object",
            PACK_FILE => "pack",
            REFERENCE_FILE => "reference",
            INDEX_FILE => "index",
            TABLE => "table",
            _ => "file",
        });
    }
    how
}

/// What a thread of a write tells the threads that it starts.
#[derive(Clone, Copy)]
pub(crate) struct Told(Rules, bool, bool);

pub(crate) fn here() -> Told {
    Told(RULES.get(), BATCH.get(), NOTHING.get())
}

impl Told {
    /// The thread that calls this (a new one, which ends with its work) flushes as the other one does.
    pub(crate) fn follow(self) {
        RULES.set(self.0);
        BATCH.set(self.1);
        NOTHING.set(self.2);
    }
}

/// The objects written out in batches so far, on all threads.
static WRITTEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// What the batches of this process still owe a folder of objects. An object that is there already may be one that no flush
/// has reached yet, so a batch that stores nothing new flushes too while another one is open, or after one that failed or was
/// cancelled. (The app's write lock lets the writes of one repository, with all its worktrees, run one after the other. This
/// holds without it.)
#[derive(Clone, Copy, Default)]
struct Owed {
    open: usize,
    debts: u64,
    paid: u64,
}

static OWED: std::sync::Mutex<std::collections::BTreeMap<PathBuf, Owed>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn owed<T>(objects: &std::path::Path, look: impl FnOnce(&mut Owed) -> T) -> T {
    let mut all = OWED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let owed = all.entry(objects.to_path_buf()).or_default();
    let answer = look(owed);
    if owed.open == 0 && owed.debts == owed.paid {
        all.remove(objects);
    }
    answer
}

/// Git's `batch` for objects that nothing names yet: while it lives, each object that this thread stores (and those that
/// [`Told::follow`] it) is only handed to the drive, and [`Batch::finish`] has the drive put all of them on the disk with
/// one flush. What names them (an index, a reference, `MERGE_HEAD`) is written after that. The objects are in their
/// places all the time, so a hook sees them. Where `core.fsync` and `core.fsyncMethod` ask for a flush of each object,
/// each is flushed. A batch within another leaves the flush to the outer one. No batch is open while a person is waited
/// for.
pub(crate) struct Batch {
    before: u64,
    objects: PathBuf,
    /// This thread was in a batch already.
    within: bool,
    done: bool,
}

/// `repo`: where the objects go.
pub(crate) fn batch(repo: &git2::Repository) -> Batch {
    let rules = RULES.get();
    let within = BATCH.replace(!(rules.asked.loose_object && rules.method == Method::Fsync));
    let before = WRITTEN.load(std::sync::atomic::Ordering::Relaxed);
    let objects = repo.commondir().join("objects");
    if !within {
        owed(&objects, |owed| owed.open += 1);
    }
    Batch { before, objects, within, done: false }
}

/// The new file whose flush is that of the whole batch. (`git gc` removes an old `tmp_obj_*`.)
const FLUSHED: &str = "tmp_obj_flush";

impl Batch {
    /// The flush is that of a new file in the folder of the objects.
    pub(crate) fn finish(mut self) -> Result<()> {
        // (another write's objects may be counted too, which only makes a flush that was not needed; who asked for no more
        // than writing out has that)
        if self.within
            || RULES.get().method == Method::WriteoutOnly
            || !BATCH.get()
            || NOTHING.get()
            || !(self.wrote() || owed(&self.objects, |owed| owed.open > 1 || owed.debts > owed.paid))
        {
            self.done = true;
            return Ok(());
        }
        // (a debt that another thread adds while this one flushes may not be in the flush)
        let debts = owed(&self.objects, |owed| owed.debts);
        // (one that fails is not done, and stays a debt)
        self.flush()
            .map(|()| {
                owed(&self.objects, |owed| owed.paid = owed.paid.max(debts));
                self.done = true;
            })
            .map_err(|e| crate::errors::git_error(format!("fatal: cannot flush the objects to the disk: {e}"), 128))
    }

    fn wrote(&self) -> bool {
        WRITTEN.load(std::sync::atomic::Ordering::Relaxed) != self.before
    }

    fn flush(&self) -> std::io::Result<()> {
        use super::lock_file::create_exclusive;
        let mut path = self.objects.join(FLUSHED);
        let file = match create_exclusive(&path) {
            // One that a killed process left goes now. One that is in use has a name of its own beside it.
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                static NUMBER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let number = NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let age = std::fs::symlink_metadata(&path).and_then(|meta| meta.modified()).map(|time| time.elapsed());
                if matches!(age, Ok(Ok(age)) if age > std::time::Duration::from_secs(60)) {
                    let _ = std::fs::remove_file(&path);
                }
                path = self.objects.join(format!("{FLUSHED}_{}_{number}", std::process::id()));
                create_exclusive(&path)?
            }
            other => other?,
        };
        note("the batch");
        let done = super::failpoint("flush:batch").and_then(|()| by_handle(&file, FILE));
        drop(file);
        let _ = std::fs::remove_file(&path);
        done
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        if !self.within {
            let debt = !self.done && BATCH.get() && self.wrote();
            owed(&self.objects, |owed| {
                owed.debts += u64::from(debt);
                owed.open -= 1;
            });
        }
        BATCH.set(self.within);
    }
}

#[cfg(unix)]
extern "C" fn flush(file: isize, how: c_int) -> c_int {
    unsafe extern "C" {
        fn fsync(fd: c_int) -> c_int;
        #[cfg(target_vendor = "apple")]
        fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
        #[cfg(target_os = "linux")]
        fn sync_file_range(fd: c_int, offset: i64, bytes: i64, flags: u32) -> c_int;
    }
    let fd = file as c_int;
    note_size(file);
    note(if how & WRITEOUT != 0 { "written out" } else { "flushed" });
    // SAFETY: plain system calls on a file that the caller holds open.
    unsafe {
        #[cfg(target_os = "linux")]
        if how & WRITEOUT != 0 {
            const WAIT_WRITE_WAIT: u32 = 1 | 2 | 4;
            if sync_file_range(fd, 0, 0, WAIT_WRITE_WAIT) == 0 {
                return 0;
            }
            // (a file system without it: a whole flush, as Git does)
        }
        // (`fsync` on macOS is what Git calls writing out: the drive keeps the file in its memory)
        #[cfg(target_vendor = "apple")]
        if how & WRITEOUT == 0 {
            const F_FULLFSYNC: c_int = 51;
            if fcntl(fd, F_FULLFSYNC) != -1 {
                return 0;
            }
        }
        loop {
            if fsync(fd) == 0 {
                return 0;
            }
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                return -1;
            }
        }
    }
}

#[cfg(windows)]
extern "C" fn flush(file: isize, how: c_int) -> c_int {
    use std::ffi::{c_char, c_void};
    type FlushEx = unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32, *mut [usize; 2]) -> i32;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn FlushFileBuffers(file: *mut c_void) -> i32;
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    static EX: std::sync::OnceLock<Option<FlushEx>> = std::sync::OnceLock::new();
    let handle = file as *mut c_void;
    note_size(file);
    note(if how & WRITEOUT != 0 { "written out" } else { "flushed" });
    // SAFETY: plain Win32 calls on a file that the caller holds open; ntdll is in every process, and the function has the
    // signature that Windows documents.
    unsafe {
        if how & WRITEOUT != 0 {
            let ex = EX.get_or_init(|| {
                let name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
                let module = GetModuleHandleW(name.as_ptr());
                if module.is_null() {
                    return None;
                }
                let found = GetProcAddress(module, c"NtFlushBuffersFileEx".as_ptr());
                (!found.is_null()).then(|| std::mem::transmute::<*mut c_void, FlushEx>(found))
            });
            const DATA_ONLY: u32 = 1;
            let mut status = [0usize; 2];
            if let Some(ex) = ex
                && ex(handle, DATA_ONLY, std::ptr::null_mut(), 0, &raw mut status) == 0
            {
                return 0;
            }
        }
        if FlushFileBuffers(handle) == 0 { -1 } else { 0 }
    }
}

/// Called where the engine starts, so that no route can miss it.
pub(crate) fn start() {
    unsafe extern "C" {
        fn p_fsync_set_policy(wanted: extern "C" fn(c_int) -> c_int, flush: extern "C" fn(isize, c_int) -> c_int);
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: a plain C function that keeps two functions which live as long as the process.
    ONCE.call_once(|| unsafe { p_fsync_set_policy(wanted, flush) });
    super::sharing::start();
    super::left_name::start();
}

// ------------------------------------------------------------------------------------------ the engine's own files

/// The files the engine writes itself. Git flushes none of them, but for those of [`Own::PseudoReference`] when it is
/// asked to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Own {
    /// Empty, it leaves a folder that Git does not take for a repository.
    Head,
    /// Empty or cut off, it takes every packed branch and tag with it.
    PackedRefs,
    /// The list of the stashes: nothing else names the older ones.
    StashLog,
    /// It holds what the person set, the remotes and what the branches follow.
    Config,
    /// `sgd-merging`: it must be there before the index says what only it explains.
    MergeNote,
    /// `MERGE_HEAD`, `MERGE_MODE` and `MERGE_MSG` when the note goes for them, and at no other time.
    MergeState,
    /// `CHERRY_PICK_HEAD`: empty, Git can neither go on nor abort.
    PickHead,
    /// A content put into the store of Git LFS: the working file that held it, perhaps its only copy, goes after that.
    /// (git-lfs flushes none.) So it is on the disk itself, whatever `core.fsyncMethod` says: that setting is about files
    /// that Git can make again or that are still elsewhere.
    LargeFile,
    /// `ORIG_HEAD` and `AUTO_MERGE`: nothing here undoes or aborts by them.
    PseudoReference,
}

/// Flushes `file` when it is one that is flushed.
pub(crate) fn file(file: &std::fs::File, what: Own) -> std::io::Result<()> {
    if what == Own::PseudoReference && !RULES.get().asked.reference {
        return Ok(());
    }
    note(&format!("{what:?}"));
    if what == Own::LargeFile {
        super::failpoint("lfs:flush")?;
        return if NOTHING.get() { Ok(()) } else { by_handle(file, FILE) };
    }
    now(file)
}

/// A new pack or the index of one, as libgit2 flushes its own, before it gets its name.
pub(crate) fn pack(file: &std::fs::File) -> std::io::Result<()> {
    match wanted(PACK_FILE) & !FOLDER {
        0 => Ok(()),
        how => by_handle(file, how),
    }
}

/// The folder in which both have got their names. (Windows has no such flush.)
pub(crate) fn pack_folder(folder: &std::path::Path) -> std::io::Result<()> {
    if cfg!(windows) || NOTHING.get() {
        return Ok(());
    }
    by_handle(&std::fs::File::open(folder)?, as_asked(RULES.get()))
}

fn now(file: &std::fs::File) -> std::io::Result<()> {
    if NOTHING.get() { Ok(()) } else { by_handle(file, as_asked(RULES.get())) }
}

fn by_handle(file: &std::fs::File, how: c_int) -> std::io::Result<()> {
    #[cfg(unix)]
    let raw = std::os::fd::AsRawFd::as_raw_fd(file) as isize;
    #[cfg(windows)]
    let raw = std::os::windows::io::AsRawHandle::as_raw_handle(file) as isize;
    if flush(raw, how) == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

// ------------------------------------------------------------------------------------------ for the tests

static NOTES: std::sync::Mutex<Option<Vec<String>>> = std::sync::Mutex::new(None);
static RECORDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What happened, in its order, while [`record_for_tests`] is on.
pub(crate) fn note(what: &str) {
    if !RECORDING.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    if let Some(notes) = NOTES.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        notes.push(what.to_string());
    }
}

static SIZES: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());

/// How long a file is when it is flushed: what is written later is not on the disk.
fn note_size(file: isize) {
    if !RECORDING.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    // SAFETY: the caller holds the file open, and `ManuallyDrop` leaves the closing to it.
    #[cfg(unix)]
    let file = unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(file as c_int) };
    // SAFETY: as above.
    #[cfg(windows)]
    let file = unsafe { <std::fs::File as std::os::windows::io::FromRawHandle>::from_raw_handle(file as _) };
    let length = std::mem::ManuallyDrop::new(file).metadata().map_or(0, |of| of.len());
    SIZES.lock().unwrap_or_else(|e| e.into_inner()).push(length);
}

/// The lengths of the files flushed since the last call, while [`record_for_tests`] was on.
#[doc(hidden)]
pub fn sizes_for_tests() -> Vec<u64> {
    std::mem::take(&mut *SIZES.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Starts to record the flushes of this process, or stops; gives what was recorded so far.
#[doc(hidden)]
pub fn record_for_tests(on: bool) -> Vec<String> {
    let mut notes = NOTES.lock().unwrap_or_else(|e| e.into_inner());
    RECORDING.store(on, std::sync::atomic::Ordering::Relaxed);
    std::mem::replace(&mut *notes, on.then(Vec::new)).unwrap_or_default()
}

/// Nothing is flushed on this thread while it lives.
#[doc(hidden)]
pub fn nothing_for_tests() -> impl Drop {
    struct Off;
    impl Drop for Off {
        fn drop(&mut self) {
            NOTHING.set(false);
        }
    }
    NOTHING.set(true);
    Off
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (With `core.fsyncObjectFiles` off, so that the words alone count.)
    fn asked(value: &str) -> Vec<&'static str> {
        Wishes::of(value, false).names()
    }

    #[test]
    fn core_fsync_is_read_as_git_reads_it() {
        let start: &[&str] = if cfg!(windows) {
            &["loose-object", "pack", "pack-metadata", "commit-graph"]
        } else {
            &["pack", "pack-metadata", "commit-graph"]
        };
        for left_out in ["", ",", "nonsense", "none,nonsense", "-", "-,index"] {
            assert_eq!(asked(left_out), start, "{left_out:?}");
        }
        assert!(asked("none").is_empty());
        assert_eq!(asked("index,none"), ["index"]);
        assert_eq!(asked("all"), ["loose-object", "pack", "pack-metadata", "commit-graph", "index", "reference"]);
        assert!(asked("none , index").contains(&"index"));
        assert!(!asked("index reference").contains(&"index"), "only a comma ends a name");
        assert!(asked("committed,-loose-object").contains(&"loose-object"), "what is asked wins");
        assert!(!asked("-pack").contains(&"pack-metadata"), "the beginning of a name is enough");
        assert!(asked("ref").contains(&"reference"));
    }
}
