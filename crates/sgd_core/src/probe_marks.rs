//! Probe, not for joining: the steps of an operation on its thread with their times, and what went on beside it.
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_char};
use std::sync::Mutex;
use std::time::Instant;

pub type Mark = (Instant, String);
pub type Span = (Instant, Instant, String);

unsafe extern "C" {
    fn git_sgd_mark_set(callback: Option<extern "C" fn(*const c_char)>);
}

thread_local! {
    static MARKS: RefCell<Option<Vec<Mark>>> = const { RefCell::new(None) };
    /// When libgit2 last asked whether to stop and was told no.
    static ASKED: Cell<Option<Instant>> = const { Cell::new(None) };
    static TOLD: Cell<bool> = const { Cell::new(false) };
}

static BESIDE: Mutex<Vec<Span>> = Mutex::new(Vec::new());

extern "C" fn from_c(what: *const c_char) {
    // SAFETY: libgit2 gives a line of its own that ends with a zero
    mark(unsafe { CStr::from_ptr(what) }.to_string_lossy());
}

/// From now on this thread's steps are kept.
pub fn begin() {
    // SAFETY: a plain function that lives as long as the process
    unsafe { git_sgd_mark_set(Some(from_c)) };
    MARKS.set(Some(Vec::new()));
    ASKED.set(None);
    TOLD.set(false);
}

pub fn mark(what: impl Into<String>) {
    let now = Instant::now();
    let _ = MARKS.try_with(|marks| {
        if let Ok(mut marks) = marks.try_borrow_mut()
            && let Some(marks) = marks.as_mut()
        {
            marks.push((now, what.into()));
        }
    });
}

pub fn take() -> Vec<Mark> {
    MARKS.take().unwrap_or_default()
}

pub(crate) fn asked(stop: bool) {
    if !stop {
        ASKED.set(Some(Instant::now()));
    } else if !TOLD.replace(true) {
        if let Some(before) = ASKED.get() {
            let _ = MARKS.try_with(|marks| {
                if let Ok(mut marks) = marks.try_borrow_mut()
                    && let Some(marks) = marks.as_mut()
                {
                    marks.push((before, "asked for a cancel, there was none".to_string()));
                }
            });
        }
        mark("asked for a cancel, THERE IS ONE");
    }
}

/// Something beside the operations, from `begun` until now.
pub fn beside(begun: Instant, what: impl Into<String>) {
    let ended = Instant::now();
    BESIDE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push((begun, ended, what.into()));
}

pub fn all_beside() -> Vec<Span> {
    std::mem::take(&mut *BESIDE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
}

/// While a folder is being removed: after 40 ms, and then every 20 ms, what of it is left.
pub(crate) struct Left(#[allow(dead_code)] std::sync::mpsc::Sender<()>);

pub(crate) fn watch_removal(folder: &std::path::Path) -> Left {
    let (alive, ended) = std::sync::mpsc::channel::<()>();
    let folder = folder.to_path_buf();
    std::thread::spawn(move || {
        let mut wait = 40;
        while ended.recv_timeout(std::time::Duration::from_millis(wait))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            wait = 20;
            let begun = Instant::now();
            let (mut left, mut folders) = (Vec::new(), vec![folder.clone()]);
            while let Some(at) = folders.pop() {
                for entry in std::fs::read_dir(&at).into_iter().flatten().flatten() {
                    let path = entry.path();
                    left.push(path.strip_prefix(&folder).unwrap_or(&path).display().to_string());
                    if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                        folders.push(path);
                    }
                }
            }
            let some: Vec<_> = left.iter().take(6).cloned().collect();
            beside(begun, format!("left of {}: {} {some:?}", folder.display(), left.len()));
        }
    });
    Left(alive)
}
