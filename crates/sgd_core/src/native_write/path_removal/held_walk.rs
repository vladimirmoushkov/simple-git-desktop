//! Emptying a folder on Linux and macOS with the folders held open. Every entry is deleted by its name below the open
//! folder that lists it, so nothing that is put in the place of a folder on the way, a link or another folder, can lead a
//! delete elsewhere. Before each delete every folder from the working folder down is looked at in its place: what is moved
//! or exchanged while the removal runs is left as it is and named.

use super::Notes;
use std::ffi::{CStr, CString, OsStr};
use std::io::{Error, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;

/// So many levels are held open from the working folder down, however deep the folders are. Of the levels below them only
/// the one that is being emptied is open, and for a look the way to it is opened again step by step.
const HELD: usize = 16;

/// What names a folder while it is open or was looked at a moment ago.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Id {
    device: u64,
    inode: u64,
}

#[derive(Clone)]
struct Level {
    name: CString,
    id: Id,
    open: Option<Arc<OwnedFd>>,
    /// The bytes of the whole path down to it.
    length: usize,
}

/// The way from the working folder to the folder that is being emptied, the last one of `levels`. A copy has the same folders
/// open, not ones that were opened again by their names.
#[derive(Clone)]
pub(super) struct Way {
    top: CString,
    top_id: Id,
    held: Arc<OwnedFd>,
    levels: Vec<Level>,
    #[cfg(test)]
    before: Option<Before>,
}

#[cfg(test)]
pub(super) type Before = Arc<dyn Fn(&str) + Send + Sync>;

#[cfg(test)]
thread_local! {
    /// Tests: called with each entry by the thread that is about to delete it, in the removals that this thread asks for. (The
    /// hook of a failpoint is only called on the thread that has set it.)
    pub(super) static BEFORE: std::cell::RefCell<Option<Before>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn c_name(name: &OsStr) -> Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| Error::from(std::io::ErrorKind::InvalidInput))
}

/// What `name` in the folder `at` is, no link followed.
fn look(at: RawFd, name: &CStr) -> Result<(Id, u32)> {
    let mut found = std::mem::MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: the name ends with a zero, and `found` has room for the answer.
    if unsafe { libc::fstatat(at, name.as_ptr(), found.as_mut_ptr(), libc::AT_SYMLINK_NOFOLLOW) } != 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: the call has filled it.
    Ok(told(&unsafe { found.assume_init() }))
}

#[allow(clippy::unnecessary_cast)] // (the numbers have other widths on macOS)
fn told(found: &libc::stat) -> (Id, u32) {
    let kind = found.st_mode as u32 & libc::S_IFMT as u32;
    (Id { device: found.st_dev as u64, inode: found.st_ino as u64 }, kind)
}

#[allow(clippy::unnecessary_cast)]
fn is_folder(kind: u32) -> bool {
    kind == libc::S_IFDIR as u32
}

/// Opens the folder `name` in `at`; a link there is refused.
fn open(at: RawFd, name: &CStr) -> Result<(OwnedFd, Id)> {
    let how = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: the name ends with a zero.
    let opened = unsafe { libc::openat(at, name.as_ptr(), how) };
    if opened < 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: just opened, and nobody else has it.
    let opened = unsafe { OwnedFd::from_raw_fd(opened) };
    let mut found = std::mem::MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: open, and `found` has room for the answer.
    if unsafe { libc::fstat(opened.as_raw_fd(), found.as_mut_ptr()) } != 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: the call has filled it.
    let (id, _) = told(&unsafe { found.assume_init() });
    Ok((opened, id))
}

/// Deletes `name` in the folder `at`: a file or a link, or with `folder` an empty folder.
fn delete(at: RawFd, name: &CStr, folder: bool) -> Result<()> {
    // SAFETY: the name ends with a zero.
    let answer = unsafe { libc::unlinkat(at, name.as_ptr(), if folder { libc::AT_REMOVEDIR } else { 0 }) };
    if answer == 0 { Ok(()) } else { Err(Error::last_os_error()) }
}

/// The names in the open folder `at`, in the order the system gives them, and whether the listing says of each that it is
/// something else than a folder (some file systems do not tell).
fn list(at: RawFd) -> Result<Vec<(CString, bool)>> {
    struct Listing(*mut libc::DIR);
    impl Drop for Listing {
        fn drop(&mut self) {
            // SAFETY: made by `fdopendir`, closed once.
            unsafe { libc::closedir(self.0) };
        }
    }
    // (opened again, so that the listing has its own place in the folder)
    let (own, _) = open(at, c".")?;
    // SAFETY: an open folder; the listing owns it from here on when the call succeeds.
    let listing = unsafe { libc::fdopendir(own.as_raw_fd()) };
    if listing.is_null() {
        return Err(Error::last_os_error());
    }
    std::mem::forget(own);
    let listing = Listing(listing);
    let mut names = Vec::new();
    loop {
        // SAFETY: the thread's own error number; a null answer with none set is the end.
        let entry = unsafe {
            *error_number() = 0;
            libc::readdir(listing.0)
        };
        if entry.is_null() {
            let error = Error::last_os_error();
            return if error.raw_os_error() == Some(0) { Ok(names) } else { Err(error) };
        }
        // SAFETY: an entry of the listing holds until the next call; its name ends with a zero.
        let (name, kind) = unsafe { (CStr::from_ptr((*entry).d_name.as_ptr()), (*entry).d_type) };
        if name != c"." && name != c".." {
            names.push((name.to_owned(), !matches!(kind, libc::DT_DIR | libc::DT_UNKNOWN)));
        }
    }
}

#[cfg(target_os = "linux")]
fn error_number() -> *mut libc::c_int {
    // SAFETY: always answers a place of this thread.
    unsafe { libc::__errno_location() }
}

#[cfg(target_os = "macos")]
fn error_number() -> *mut libc::c_int {
    // SAFETY: always answers a place of this thread.
    unsafe { libc::__error() }
}

/// Whether the system itself refuses to take a folder away as a file. Linux does for everybody. Elsewhere the superuser may be
/// allowed to, and the entry is looked at first.
fn folders_are_refused() -> bool {
    // SAFETY: only answers a number.
    cfg!(target_os = "linux") || unsafe { libc::geteuid() } != 0
}

/// What became of an entry.
pub(super) enum Step {
    /// Whether it is gone.
    Done(bool),
    /// It is a folder, and the last one of the way now.
    Entered,
}

/// A folder that is being emptied.
struct Emptying {
    /// What is still to delete in it.
    names: std::vec::IntoIter<(CString, bool)>,
    all_gone: bool,
    /// The length of its path in the notices.
    rel: usize,
}

/// The folder of the way that is not in its place any more: how many levels below the working folder it is.
struct Changed(usize);

impl Way {
    /// The way to the folder `below` (its parts) of the working folder `top`. An error: a part is a link, or not there.
    pub(super) fn to(top: &Path, below: &[&OsStr]) -> Result<Way> {
        let top = c_name(top.as_os_str())?;
        let (held, top_id) = open(libc::AT_FDCWD, &top)?;
        let mut way = Way {
            top,
            top_id,
            held: Arc::new(held),
            levels: Vec::new(),
            #[cfg(test)]
            before: BEFORE.with_borrow(Option::clone),
        };
        for part in below {
            let name = c_name(part)?;
            let (opened, id) = open(way.here().map_err(|_| Error::other("a folder above it changed"))?, &name)?;
            way.enter(name, opened, id);
        }
        Ok(way)
    }

    fn enter(&mut self, name: CString, opened: OwnedFd, id: Id) {
        if self.levels.len() > HELD
            && let Some(above) = self.levels.last_mut()
        {
            above.open = None;
        }
        let length = self.length_of(&name);
        self.levels.push(Level { name, id, open: Some(Arc::new(opened)), length });
    }

    /// The bytes of the whole path of `name` in the last folder of the way.
    fn length_of(&self, name: &CStr) -> usize {
        self.levels.last().map_or(self.top.as_bytes().len(), |level| level.length) + 1 + name.to_bytes().len()
    }

    /// The folder that is being emptied, opened again when it had to be closed for one below it.
    fn here(&mut self) -> std::result::Result<RawFd, Changed> {
        if self.levels.last().is_some_and(|level| level.open.is_none()) {
            let opened = self.walk(true)?;
            if let Some(level) = self.levels.last_mut() {
                level.open = opened.map(Arc::new);
            }
        }
        match self.levels.last() {
            None => Ok(self.held.as_raw_fd()),
            Some(level) => level.open.as_ref().map(|open| open.as_raw_fd()).ok_or(Changed(self.levels.len())),
        }
    }

    /// Looks at every folder of the way in its place; the first that is gone, is another one or a link ends it. With `last` the
    /// last one is opened as well.
    fn walk(&self, last: bool) -> std::result::Result<Option<OwnedFd>, Changed> {
        if !look(libc::AT_FDCWD, &self.top).is_ok_and(|(id, _)| id == self.top_id) {
            return Err(Changed(0));
        }
        let mut at = self.held.as_raw_fd();
        let mut step: Option<OwnedFd> = None;
        for (number, level) in self.levels.iter().enumerate() {
            let is_last = number + 1 == self.levels.len();
            match &level.open {
                None if last || !is_last => {
                    let opened = open(at, &level.name).ok().filter(|(_, id)| *id == level.id);
                    let (opened, _) = opened.ok_or(Changed(number + 1))?;
                    at = opened.as_raw_fd();
                    // (the step before is closed now)
                    step = Some(opened);
                }
                open => {
                    if !look(at, &level.name).is_ok_and(|(id, _)| id == level.id) {
                        return Err(Changed(number + 1));
                    }
                    if let Some(open) = open {
                        at = open.as_raw_fd();
                    }
                }
            }
        }
        Ok(step)
    }

    /// The last folder of the way, with every folder down to it in its place at this moment.
    fn here_in_place(&mut self) -> std::result::Result<RawFd, Changed> {
        let here = self.here()?;
        self.walk(false).map(|_| here)
    }

    /// What is said of `rel`, below the way, when a folder above it is not in its place.
    fn above_changed(&self, rel: &str, changed: &Changed) -> String {
        let above = match changed.0 {
            0 => "the working folder".to_string(),
            levels => {
                let names: Vec<_> = self.levels[..levels].iter().map(|level| level.name.to_string_lossy()).collect();
                format!("the folder {} above it", names.join("/"))
            }
        };
        format!("{rel} was left as it is ({above} changed while it was being removed)")
    }

    /// Whether the folders below the last one of the way are too deep to be held open with everything above them.
    pub(super) fn is_deep(&self) -> bool {
        self.levels.len() >= HELD
    }

    /// Goes back from the last folder of the way, which stays as it is.
    pub(super) fn step_back(&mut self) {
        self.levels.pop();
    }

    /// Deletes `name` in the last folder of the way, and everything below it; whether it is gone. What stays is told in `notes`.
    /// (A loop: the depth of the folders takes no room on the stack.)
    pub(super) fn delete_all(&mut self, name: &CStr, no_folder: bool, rel: &str, notes: &mut Notes) -> bool {
        // one text for all, which gets the names on the way down and loses them on the way up
        let mut rel = rel.to_string();
        let mut open: Vec<Emptying> = Vec::new();
        let mut step = self.delete(name, no_folder, &rel, notes);
        loop {
            match step {
                Step::Entered => match self.names(&rel, notes) {
                    Some(names) => open.push(Emptying { names: names.into_iter(), all_gone: true, rel: rel.len() }),
                    None => {
                        self.step_back();
                        step = Step::Done(false);
                        continue;
                    }
                },
                Step::Done(gone) => {
                    let Some(folder) = open.last_mut() else { return gone };
                    folder.all_gone &= gone;
                    rel.truncate(folder.rel);
                }
            }
            let Some(folder) = open.last_mut() else { return false };
            step = match folder.names.next() {
                Some((name, no_folder)) => {
                    rel.push('/');
                    rel.push_str(&name.to_string_lossy());
                    self.delete(&name, no_folder, &rel, notes)
                }
                None => {
                    let emptied = folder.all_gone;
                    open.pop();
                    Step::Done(self.leave(emptied, &rel, notes))
                }
            };
        }
    }

    /// Deletes a file or a link, or enters a folder. `no_folder`: a listing said so.
    pub(super) fn delete(&mut self, name: &CStr, no_folder: bool, rel: &str, notes: &mut Notes) -> Step {
        #[cfg(test)]
        self.before.iter().for_each(|before| before(rel));
        if crate::native_write::failpoint_armed()
            && let Err(error) = crate::native_write::failpoint(&format!("remove-untracked:entry:{rel}"))
        {
            notes.add(format!("{rel} was left as it is ({error})"));
            return Step::Done(false);
        }
        // No path is handed to the system, so it sets no end to the depth: a path it would refuse is refused here, as by Git. (And
        // each delete looks at all the levels above it.)
        if self.length_of(name) >= libc::PATH_MAX as usize {
            let error = Error::from_raw_os_error(libc::ENAMETOOLONG);
            notes.add(format!("{rel} was left as it is (it could not be looked at: {})", super::reason(&error)));
            return Step::Done(false);
        }
        // right before the delete: the folders above are the ones that were entered
        let here = match self.here_in_place() {
            Ok(here) => here,
            Err(changed) => {
                notes.add(self.above_changed(rel, &changed));
                return Step::Done(false);
            }
        };
        // (the system deletes it only while it is no folder, in one step; whatever else it answers is looked into)
        if no_folder && folders_are_refused() && delete(here, name, false).is_ok() {
            return Step::Done(true);
        }
        let (id, kind) = match look(here, name) {
            Ok(found) => found,
            Err(error) if crate::not_there::is_absent(&error) => return Step::Done(true),
            Err(error) => {
                notes.add(format!("{rel} was left as it is (it could not be looked at: {})", super::reason(&error)));
                return Step::Done(false);
            }
        };
        if is_folder(kind) {
            return self.enter_folder(here, name, id, rel, notes);
        }
        // (a link goes as a link)
        Step::Done(gone(delete(here, name, false), rel, notes))
    }

    fn enter_folder(&mut self, above: RawFd, name: &CStr, id: Id, rel: &str, notes: &mut Notes) -> Step {
        match open(above, name) {
            Ok((opened, now)) if now == id => {
                self.enter(name.to_owned(), opened, id);
                return Step::Entered;
            }
            Err(error) if crate::not_there::is_missing(&error) => return Step::Done(true),
            Err(error) if !matches!(error.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => {
                notes.add(format!("{rel} could not be emptied ({}) and was left as it is", super::reason(&error)));
            }
            // a link, a file or another folder came in between
            _ => notes.add(format!("{rel} was left as it is (it changed while it was being removed)")),
        }
        Step::Done(false)
    }

    /// Goes back up from the last folder of the way and deletes it, when it was emptied and is still the one that was.
    pub(super) fn leave(&mut self, emptied: bool, rel: &str, notes: &mut Notes) -> bool {
        let still = if emptied { self.walk(false).map(|_| ()) } else { Ok(()) };
        let depth = self.levels.len();
        let told = still.err().map(|changed| match changed.0 {
            level if level == depth => format!("{rel} was left as it is (it changed while it was being removed)"),
            _ => self.above_changed(rel, &changed),
        });
        let Some(Level { name, .. }) = self.levels.pop() else { return false };
        if !emptied {
            return false;
        }
        let above = match (told, self.here()) {
            (None, Ok(above)) => above,
            (Some(told), _) => {
                notes.add(told);
                return false;
            }
            (None, Err(changed)) => {
                notes.add(self.above_changed(rel, &changed));
                return false;
            }
        };
        gone(delete(above, &name, true), rel, notes)
    }

    /// What is in the last folder of the way; None, and a notice, when that can't be told.
    pub(super) fn names(&mut self, rel: &str, notes: &mut Notes) -> Option<Vec<(CString, bool)>> {
        let here = match self.here() {
            Ok(here) => here,
            Err(changed) => {
                notes.add(self.above_changed(rel, &changed));
                return None;
            }
        };
        match list(here) {
            Ok(names) => Some(names),
            Err(error) => {
                notes.add(format!("{rel} could not be emptied ({}) and was left as it is", super::reason(&error)));
                None
            }
        }
    }
}

/// Whether the entry is gone after `deleted`; one that is not is told in `notes`.
fn gone(deleted: Result<()>, rel: &str, notes: &mut Notes) -> bool {
    match deleted {
        Ok(()) => true,
        Err(error) if crate::not_there::is_missing(&error) => true,
        Err(error) => {
            notes.add(format!("{rel} could not be removed ({}) and was left as it is", super::reason(&error)));
            false
        }
    }
}
