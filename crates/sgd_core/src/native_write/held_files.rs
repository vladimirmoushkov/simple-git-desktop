//! The old files of a move stay open from the proof's look until each of them is deleted (Windows, NTFS).
//!
//! The proof opens every file that the move takes away or replaces, and the writer used to open each once more, to look again
//! and to delete it. Opening and closing a file is dear on Windows, with a virus scanner more than without. So each is opened
//! once: the handle of the first look is kept, and the second look and the deletion are made on it. What is deleted is then
//! the very file that was proved.
//!
//! **What stays as it was.** The whole proof comes before the first change. Before a file is deleted its kind, size and times are
//! asked again, now of the very file that the proof saw, and whether its name still leads to it. One that was renamed or
//! replaced meanwhile is let go, and what has its name now is looked at and judged as before.
//!
//! **What others notice.** While a file is open here, a program that opens it without sharing the deletion gets the error it
//! gets beside any program that uses the file, and a folder above it cannot be renamed. That is right for a file that is about
//! to go: what the other program would write there would go with it. It gets its error, the move goes on, nothing is lost.
//! So nothing is kept open but the unchanged files of the move, no longer than the move lasts, and never while a program of the
//! person runs (a hook, a filter, a signing program, ssh), which may want them: [`let_go`] is called before one is started.
//! The handles are not inherited by any program.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

/// The most files that one move keeps open. So many were measured: the system needs less than 1 MB of its memory for them, and
/// opening and closing them stays as quick for each file as for a few. What is above is closed after its look, as all were before.
pub(super) const MOST: usize = 50_000;

thread_local! {
    /// Those of this thread's moves, for [`let_go`]: a program is started by the thread whose move it belongs to.
    static OPEN: RefCell<Vec<Weak<HeldFiles>>> = const { RefCell::new(Vec::new()) };
}

/// Files by their paths in the working folder. Whatever becomes of the move (done, refused, cancelled, a panic), they are
/// closed when this goes.
pub(super) struct HeldFiles {
    files: Mutex<HashMap<String, File>>,
    /// How many more may be kept.
    room: AtomicUsize,
    /// Where the working folder is, as the system tells it of an open folder. None: nothing is kept open here.
    root: Option<OsString>,
    /// For a test: how many were deleted, or looked at again, through the handle of the proof's look.
    #[cfg(test)]
    used: AtomicUsize,
}

#[cfg(test)]
thread_local! {
    /// A test sets this on its own thread, to reach the limit with a few files.
    static LIMIT: std::cell::Cell<usize> = const { std::cell::Cell::new(MOST) };
}

impl HeldFiles {
    pub(super) fn of(workdir: &Path) -> Arc<HeldFiles> {
        #[cfg(not(test))]
        let most = MOST;
        #[cfg(test)]
        let most = LIMIT.get();
        Self::at(real_root(workdir), most)
    }

    /// For a move that takes nothing away.
    pub(super) fn none() -> Arc<HeldFiles> {
        Self::at(None, 0)
    }

    fn at(root: Option<OsString>, most: usize) -> Arc<HeldFiles> {
        let room = AtomicUsize::new(if root.is_some() { most } else { 0 });
        let held = Arc::new(HeldFiles {
            files: Mutex::default(),
            room,
            root,
            #[cfg(test)]
            used: AtomicUsize::new(0),
        });
        if held.root.is_some() {
            OPEN.with_borrow_mut(|open| {
                open.retain(|one| one.strong_count() > 0);
                open.push(Arc::downgrade(&held));
            });
        }
        held
    }

    fn files(&self) -> MutexGuard<'_, HashMap<String, File>> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the next file would be kept: its look then asks for what the deletion needs.
    pub(super) fn has_room(&self) -> bool {
        self.room.load(Ordering::Relaxed) > 0
    }

    /// Keeps `file`, which was opened at `path`, or closes it when there is no more room.
    pub(super) fn keep(&self, path: &str, file: File) {
        if self.room.try_update(Ordering::Relaxed, Ordering::Relaxed, |room| room.checked_sub(1)).is_ok() {
            self.files().insert(path.to_string(), file);
            super::marks::KEPT.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The file that was opened at `path`, to be deleted: None when it was not kept, or is not at that name any more.
    pub(super) fn take(&self, path: &str) -> Option<File> {
        let file = self.files().remove(path)?;
        if !self.leads_to(path, &file) {
            return None;
        }
        super::marks::USED.fetch_add(1, Ordering::Relaxed);
        #[cfg(test)]
        self.used.fetch_add(1, Ordering::Relaxed);
        Some(file)
    }

    /// Closes the file at `path`: it does not go by its times alone.
    pub(super) fn close(&self, path: &str) {
        let file = self.files().remove(path);
        drop(file);
    }

    /// Closes all, and keeps no other. Closing takes its time on Windows, so as many threads do it as looked at the files.
    fn close_all(&self) {
        self.room.store(0, Ordering::Relaxed);
        let files: Vec<Mutex<Option<File>>> =
            std::mem::take(&mut *self.files()).into_values().map(|file| Mutex::new(Some(file))).collect();
        super::worktree_writer::parallel_chunked(
            &files,
            &AtomicBool::new(false),
            || (),
            |(), file| drop(file.lock().unwrap_or_else(PoisonError::into_inner).take()),
            &|| {},
            64,
        );
    }

    #[cfg(windows)]
    fn leads_to(&self, path: &str, file: &File) -> bool {
        let Some(root) = &self.root else { return false };
        let mut place = root.clone();
        for part in path.split('/') {
            place.push("\\");
            place.push(part);
        }
        super::path_removal::opened_path(file) == Some(place)
    }

    #[cfg(not(windows))]
    fn leads_to(&self, _: &str, _: &File) -> bool {
        false
    }
}

impl Drop for HeldFiles {
    fn drop(&mut self) {
        self.close_all();
    }
}

/// A program is about to be started that may want the files of this thread's moves: they are closed, and the moves go on as they
/// do without them.
pub(crate) fn let_go() {
    for held in OPEN.take().iter().filter_map(Weak::upgrade) {
        held.close_all();
    }
}

/// The claims above (a file that is open can be renamed and replaced, and tells its name then; a folder above it cannot be renamed)
/// are those of NTFS.
#[cfg(windows)]
fn real_root(workdir: &Path) -> Option<OsString> {
    use std::os::windows::fs::OpenOptionsExt;
    if !super::path_removal::pinned_walk_holds(workdir) {
        return None;
    }
    let folder = std::fs::OpenOptions::new()
        .access_mode(0x80) // FILE_READ_ATTRIBUTES
        .share_mode(7)
        .custom_flags(0x0200_0000) // a folder; the working folder itself may be reached through a link
        .open(workdir)
        .ok()?;
    super::path_removal::opened_path(&folder)
}

#[cfg(not(windows))]
fn real_root(_: &Path) -> Option<OsString> {
    None
}

#[cfg(test)]
#[path = "held_files_tests.rs"]
mod tests;
