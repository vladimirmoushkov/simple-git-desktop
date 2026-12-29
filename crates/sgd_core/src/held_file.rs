//! Windows: another program (a virus scanner, an editor, a backup) can hold a file so that nobody else can open it, mostly for some
//! milliseconds after it was written. What is read of the Git folder waits for that, as the writes do: references, `HEAD`, the
//! configuration and the index. One that stays held is the system's error after a second, and the operation that failed by it says which
//! file it was ([`told`]). Elsewhere these are plain reads.

use crate::errors::{GitError, Unsupported, busy_error, git_error, unsupported_error};
use crate::model::RepositoryLocation;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Result;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// `std::fs::read`.
pub(crate) fn read(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    let answer = patiently(path.as_ref(), || std::fs::read(path.as_ref()));
    // (a file that counts as held in a test cannot be read there: this is the error that Windows has for one)
    #[cfg(test)]
    let answer = answer.map_err(|error| {
        match FREE_AFTER.get() > 0 && HELD.with_borrow(|held| held.as_deref() == Some(path.as_ref())) {
            true => std::io::ErrorKind::ResourceBusy.into(),
            false => error,
        }
    });
    answer
}

/// `std::fs::read_to_string`.
pub(crate) fn read_to_string(path: impl AsRef<Path>) -> Result<String> {
    patiently(path.as_ref(), || std::fs::read_to_string(path.as_ref()))
}

/// `File::open`.
pub(crate) fn open(path: impl AsRef<Path>) -> Result<std::fs::File> {
    patiently(path.as_ref(), || std::fs::File::open(path.as_ref()))
}

/// How long one operation waits for held files.
const PATIENCE_MS: u64 = {
    let pauses = crate::native_patch::BUSY_PAUSES_MS;
    pauses[0] + pauses[1] + pauses[2] + pauses[3] + pauses[4]
};

/// For how long a file that a read has waited for in vain gets one try from each further read: an opening is several reads,
/// one after the other, and each would wait its second for the same file.
const IN_VAIN: Duration = Duration::from_secs(5);

/// When a read gave up a file.
static GIVEN_UP: Mutex<Vec<(PathBuf, Instant)>> = Mutex::new(Vec::new());

fn given_up() -> MutexGuard<'static, Vec<(PathBuf, Instant)>> {
    let mut files = GIVEN_UP.lock().unwrap_or_else(PoisonError::into_inner);
    files.retain(|(_, when)| when.elapsed() < IN_VAIN);
    files
}

/// The person asks again (F5): the next read waits its second for every file of the repository, whatever was given up.
pub(crate) fn ask_anew(location: &RepositoryLocation) {
    given_up().retain(|(file, _)| !is_of(location, file));
}

fn is_of(location: &RepositoryLocation, file: &Path) -> bool {
    file.starts_with(&location.common_directory) || file.starts_with(&location.git_directory)
}

/// What the operation of this thread has waited already.
struct Waited {
    /// By file: the milliseconds that were waited for it.
    files: HashMap<PathBuf, u64>,
    /// All of them count together: a read, which can be asked again. Else each file has its own second, and one that is free
    /// again counts as new: a write that has begun does not give up because it had to wait before.
    together: bool,
}

thread_local! {
    static WAITED: RefCell<Option<Waited>> = const { RefCell::new(None) };
}

/// The waits of this thread belong to one operation until this goes. Inside another one it changes nothing.
pub(crate) struct OneWait {
    is_outermost: bool,
    _thread: std::marker::PhantomData<*const ()>,
}

impl Drop for OneWait {
    fn drop(&mut self) {
        if self.is_outermost {
            WAITED.set(None);
        }
    }
}

fn one_wait(together: bool) -> OneWait {
    let is_outermost = WAITED.with_borrow_mut(|waited| {
        let is_outermost = waited.is_none();
        waited.get_or_insert_with(|| Waited { files: HashMap::new(), together });
        is_outermost
    });
    OneWait { is_outermost, _thread: std::marker::PhantomData }
}

/// No more waiting on this thread until this goes: the operation before this one has waited, and the file is still held.
pub(crate) fn no_wait() -> OneWait {
    let wait = one_wait(true);
    WAITED.with_borrow_mut(|waited| {
        if let Some(waited) = waited.as_mut().filter(|_| wait.is_outermost) {
            waited.files.insert(PathBuf::new(), PATIENCE_MS);
        }
    });
    wait
}

/// The waits of a write that begins now. What it needs and libgit2 reads, which waits for less than a tenth of a second, is
/// waited for here, while nothing is changed. (The index is read through this module.)
/// `Git::in_write_lock` is the only place that calls it: the functions of `native_write`, called by themselves, do not wait.
pub(crate) fn before_a_write(location: &RepositoryLocation) -> OneWait {
    let wait = one_wait(false);
    if cfg!(any(windows, test)) {
        for (file, _) in held_files(location).into_iter().filter(|(_, name)| name != "index") {
            is_free(&file);
        }
    }
    wait
}

/// A read as one question to the repository: it waits a second at most for all held files together, and one that failed by a
/// file libgit2 did not wait for is asked again as soon as the file is free.
pub(crate) fn one_read<T>(
    location: impl Fn() -> Option<RepositoryLocation>,
    mut ask: impl FnMut() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let _wait = one_wait(true);
    let mut answer = ask();
    if answer.is_ok() {
        // (one that is free again is waited for the next time; the files are looked at without the lock)
        let files: Vec<PathBuf> = given_up().iter().map(|(file, _)| file.clone()).collect();
        if !files.is_empty() {
            let at = location();
            let is_free_again = |file: &PathBuf| at.as_ref().is_some_and(|at| is_of(at, file)) && !is_held(file);
            let free: Vec<PathBuf> = files.into_iter().filter(is_free_again).collect();
            given_up().retain(|(file, _)| !free.contains(file));
        }
    }
    for _ in 0..crate::native_patch::BUSY_PAUSES_MS.len() {
        let Err(error) = &answer else { return answer };
        if !can_follow(error) || !cfg!(any(windows, test)) {
            return answer;
        }
        let held = location().and_then(|location| held_in_a_read(&location));
        if !held.is_some_and(|(file, _)| is_free(&file)) {
            return answer;
        }
        answer = ask();
    }
    answer
}

/// Whether the file is not held, or no longer after a wait.
fn is_free(file: &Path) -> bool {
    patiently(file, || if is_held(file) { Err(std::io::ErrorKind::ResourceBusy.into()) } else { Ok(()) }).is_ok()
}

/// `read`, again after a growing pause while another program holds the file (one second in all, and what is left of it in an
/// operation that has waited before).
pub(crate) fn patiently<T>(path: &Path, read: impl Fn() -> Result<T>) -> Result<T> {
    let is_read = WAITED.with_borrow(|waited| waited.as_ref().is_some_and(|waited| waited.together));
    let before = WAITED.with_borrow(|waited| match waited {
        Some(waited) if waited.together => {
            let in_vain = given_up().iter().any(|(file, _)| file == path);
            if in_vain { PATIENCE_MS } else { waited.files.values().sum() }
        }
        Some(waited) => waited.files.get(path).copied().unwrap_or(0),
        None => 0,
    });
    let mut now = 0;
    let mut answer = read();
    for pause in crate::native_patch::BUSY_PAUSES_MS {
        let pause = pause.min(PATIENCE_MS.saturating_sub(before + now));
        if pause == 0 || !answer.as_ref().is_err_and(crate::native_patch::held_by_another) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(pause));
        now += pause;
        answer = read();
    }
    let is_given_up = answer.as_ref().is_err_and(crate::native_patch::held_by_another);
    WAITED.with_borrow_mut(|waited| {
        if let Some(waited) = waited.as_mut().filter(|waited| now > 0 && (waited.together || is_given_up)) {
            *waited.files.entry(path.to_path_buf()).or_insert(0) += now;
        }
    });
    if !is_given_up {
        given_up().retain(|(file, _)| file != path);
    } else if is_read && now > 0 {
        given_up().push((path.to_path_buf(), Instant::now()));
    }
    answer
}

thread_local! {
    static PATIENT: Cell<bool> = const { Cell::new(false) };
}

/// While this is there, libgit2 waits on this thread for files that another program holds, a second in all, before its own few
/// tries count (patch 126 of `third_party/libgit2-sys`). It is for a repository that is being made: libgit2 writes many files
/// of it, and a call that ended half-way cannot be repeated. Inside another one it changes nothing.
pub(crate) struct Patience {
    is_outermost: bool,
    _thread: std::marker::PhantomData<*const ()>,
}

pub(crate) fn patience() -> Patience {
    let is_outermost = !PATIENT.replace(true);
    if is_outermost {
        set_patience(PATIENCE_MS as u32);
    }
    Patience { is_outermost, _thread: std::marker::PhantomData }
}

impl Drop for Patience {
    fn drop(&mut self) {
        if self.is_outermost {
            PATIENT.set(false);
            set_patience(0);
        }
    }
}

/// The answer: what was left of it.
#[cfg(windows)]
fn set_patience(milliseconds: u32) -> u32 {
    unsafe extern "C" {
        fn git_win32_set_patience(milliseconds: std::ffi::c_uint) -> std::ffi::c_uint;
    }
    // SAFETY: the function sets a number of this thread
    unsafe { git_win32_set_patience(milliseconds) }
}

#[cfg(not(windows))]
fn set_patience(_: u32) -> u32 {
    0
}

/// Renames a folder. Windows refuses that while another program has a file in it open: it tries again for a second.
pub(crate) fn move_folder(from: &Path, to: &Path) -> Result<()> {
    let begun = Instant::now();
    loop {
        let answer = std::fs::rename(from, to);
        // (ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION)
        let is_held = |error: &std::io::Error| cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32));
        if !answer.as_ref().is_err_and(is_held) || begun.elapsed() >= Duration::from_millis(PATIENCE_MS) {
            return answer;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// [`told`] for a repository that is being made in `git_directory`.
pub(crate) fn told_new(git_directory: &Path, error: anyhow::Error) -> anyhow::Error {
    let (git_directory, common_directory) = (git_directory.to_path_buf(), git_directory.to_path_buf());
    told(&RepositoryLocation { common_directory, git_directory, worktree_path: None, is_bare: false }, error)
}

/// `name` is held for good: what a fetch, a pull, a push, a write and a read say, each in place of what followed from it.
pub(crate) fn sentence(name: &str, also: &str) -> String {
    format!(
        "cannot read {name}: another program holds its file in the repository's folder open.{also} Try again in a moment"
    )
}

/// The error of an operation that has failed, with the reason a person can do something about: while another program holds `HEAD`,
/// its branch, `packed-refs`, the configuration or the index, libgit2 and the readers here call them missing, unborn or not
/// supported. The files are looked at only now. An error that did not follow from the held file (a branch that exists already, a
/// write that ended half-way) keeps its words and says the other thing after them.
pub(crate) fn told(location: &RepositoryLocation, error: anyhow::Error) -> anyhow::Error {
    let unsupported = error.downcast_ref::<Unsupported>().map(|error| error.operation.clone());
    let code = error.downcast_ref::<GitError>().map(|error| error.exit_code);
    if !can_follow(&error) || error.is::<crate::errors::Busy>() {
        return error;
    }
    let said = format!("{error:#}");
    if said.contains("another program") {
        return error;
    }
    let Some((_, name)) = held_now(location) else { return error };
    if let Some(operation) = unsupported {
        return unsupported_error(operation, sentence(&name, ""));
    }
    let code = code.unwrap_or(128);
    match follows(&said, &name) {
        true => git_error(format!("fatal: {}.", sentence(&name, "")), code),
        false => git_error(format!("{}\nAlso {}.", said.trim_end(), sentence(&name, "")), code),
    }
}

/// [`told`] for a list of the branches, which the file of every branch can end: `Busy`, so that whoever shows a list keeps it
/// and reads again.
pub(crate) fn told_branches(location: &RepositoryLocation, error: anyhow::Error) -> anyhow::Error {
    if !can_follow(&error) || error.is::<crate::errors::Busy>() {
        return error;
    }
    let Some((_, name)) = held_in_a_read(location) else { return error };
    // (a fault that did not follow from it keeps its words)
    match error.is::<GitError>() && !follows(&format!("{error:#}"), &name) {
        true => told(location, error),
        false => held_branches(&name),
    }
}

/// Why the branches cannot be listed now, when that is a file another program holds.
pub(crate) fn no_branches(location: &RepositoryLocation) -> Option<anyhow::Error> {
    held_in_a_read(location).map(|(_, name)| held_branches(&name))
}

fn held_branches(name: &str) -> anyhow::Error {
    busy_error("the branches", format!("{IT_HOLDS}{name} in the repository's folder open"))
}

/// [`one_read`] of the built-in engine for what is no list of branches: `Busy` when it failed while a file that names a commit is
/// held. `what`: in words that a person reads ("the history").
pub(crate) fn one_answer<T>(
    git: &crate::Git,
    location: &RepositoryLocation,
    what: &str,
    mut ask: impl FnMut() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    if !git.is_native() {
        return ask();
    }
    one_read(|| Some(location.clone()), ask).map_err(|error| {
        let error = crate::partial_clone::told_read(location, what, error);
        let held =
            if can_follow(&error) && !error.is::<crate::errors::Busy>() { held_in_a_read(location) } else { None };
        // (a real fault is told by the next read, when nothing is held)
        held.map_or(error, |(_, name)| busy_error(what, format!("{IT_HOLDS}{name} in the repository's folder open")))
    })
}

/// Whether a held file is why the reference `name` could not be read.
pub(crate) fn hides(common: &Path, name: &str) -> bool {
    cfg!(any(windows, test)) && (is_held(&common.join(name)) || is_held(&common.join("packed-refs")))
}

/// Whether a held file can be behind the error: a cancellation, a question to the person and the like are no failures.
fn can_follow(error: &anyhow::Error) -> bool {
    error.is::<Unsupported>()
        || error.is::<GitError>()
        || error.is::<crate::errors::Busy>()
        || error.is::<git2::Error>()
        || error.is::<std::io::Error>()
}

/// [`told`] for a status: `Busy`, so that whoever shows one keeps the last good one and reads again.
pub(crate) fn told_status(location: &RepositoryLocation, error: anyhow::Error) -> anyhow::Error {
    if !error.is::<Unsupported>() && !error.is::<crate::errors::Busy>() {
        return error;
    }
    match held_in_a_read(location) {
        Some((_, name)) => busy_error("status", format!("{IT_HOLDS}{name} in the repository's folder open")),
        None => error,
    }
}

/// (it: the other program, which the words of `Busy` begin with)
const IT_HOLDS: &str = "it holds ";

/// A file without which the branch can still be told.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Held {
    Index,
    PackedRefs,
    /// That of another branch, such as the upstream.
    Branch,
}

/// The held file that ended a status with `error`, when only the index, packed-refs or another branch was it and none that tells
/// the branch is held now.
pub(crate) fn leaves_the_branch(location: &RepositoryLocation, error: &anyhow::Error) -> Option<Held> {
    let reason = crate::errors::busy(error)?.reason.strip_prefix(IT_HOLDS)?;
    let own = held_files(location).swap_remove(1).1;
    let held = match reason.split(' ').next()? {
        "index" => Held::Index,
        "packed-refs" => Held::PackedRefs,
        name if name.starts_with("refs/") && name != own => Held::Branch,
        _ => return None,
    };
    held_now(location).is_none_or(|(_, name)| ["index", "packed-refs"].contains(&name.as_str())).then_some(held)
}

/// Whether what was said is only that the file `name` could not be read. (The system's own words are in the person's language.)
fn follows(said: &str, name: &str) -> bool {
    let system = [32, 33].map(|code| std::io::Error::from_raw_os_error(code).to_string());
    let Some(said) = said.trim_end().strip_prefix("fatal: ") else { return false };
    let own = system.iter().fold(said.to_string(), |said, words| said.replace(words.as_str(), ""));
    own.is_empty() || own.contains(name) && !own.contains('\n') && !own.contains(". ")
}

/// The files that most operations need, with the names Git has for them.
fn held_files(location: &RepositoryLocation) -> Vec<(PathBuf, String)> {
    let (own, common) = (&location.git_directory, &location.common_directory);
    let mut files = vec![(own.join("HEAD"), "HEAD".to_string())];
    let head = std::fs::read(own.join("HEAD")).unwrap_or_default();
    if let Some(branch) = std::str::from_utf8(&head).ok().and_then(|head| head.strip_prefix("ref:"))
        && git2::Reference::is_valid_name(branch.trim())
    {
        files.push((common.join(branch.trim()), branch.trim().to_string()));
    }
    files.extend(["packed-refs", "config"].map(|name| (common.join(name), name.to_string())));
    files.extend(["config.worktree", "index"].map(|name| (own.join(name), name.to_string())));
    files.extend(files_of_tables(common));
    if own != common {
        files.extend(files_of_tables(own));
    }
    files
}

/// Where the references are in tables: the list of them and those that it names, of the store in this Git folder.
fn files_of_tables(git_dir: &Path) -> Vec<(PathBuf, String)> {
    let folder = git_dir.join("reftable");
    let list = std::fs::read_to_string(folder.join("tables.list")).unwrap_or_default();
    // (a list that is held has no text here, and is found itself)
    let names = std::iter::once("tables.list").chain(list.lines());
    names.map(|name| (folder.join(name), format!("reftable/{name}"))).collect()
}

/// A read of the store in the Git folder `git_dir`, which can be another worktree's or a submodule's: again when it failed
/// while another program held one of its files.
pub(crate) fn read_tables<T>(
    git_dir: &Path,
    read: impl Fn() -> std::result::Result<T, git2::Error>,
) -> std::result::Result<T, git2::Error> {
    let mut answer = read();
    for _ in 0..crate::native_patch::BUSY_PAUSES_MS.len() {
        if answer.is_ok() || !cfg!(any(windows, test)) {
            break;
        }
        let held = files_of_tables(git_dir).into_iter().find(|(file, _)| is_held(file));
        if !held.is_some_and(|(file, _)| is_free(&file)) {
            break;
        }
        answer = read();
    }
    answer
}

/// The first of them that another program holds at this moment.
fn held_now(location: &RepositoryLocation) -> Option<(PathBuf, String)> {
    if !cfg!(any(windows, test)) {
        return None;
    }
    held_files(location).into_iter().find(|(file, _)| is_held(file))
}

/// The same with the files of all branches, for a read.
fn held_in_a_read(location: &RepositoryLocation) -> Option<(PathBuf, String)> {
    if !cfg!(any(windows, test)) {
        return None;
    }
    held_now(location).or_else(|| {
        let branches = crate::ref_store::loose_below(&location.common_directory, &crate::ref_store::BRANCHES);
        let mut files = branches.into_iter().map(|name| (location.common_directory.join(&name), name));
        files.find(|(file, _)| is_held(file))
    })
}

/// Whether another program holds the file of a reference below one of the folders.
pub(crate) fn one_is_held(common: &Path, folders: &[&str]) -> bool {
    cfg!(any(windows, test))
        && crate::ref_store::loose_below(common, folders).iter().any(|name| is_held(&common.join(name)))
}

fn is_held(file: &Path) -> bool {
    #[cfg(test)]
    if HELD.with_borrow(|held| held.as_deref() == Some(file)) {
        FREE_AFTER.set(FREE_AFTER.get().saturating_sub(usize::from(FREE_AFTER.get() != usize::MAX)));
        return FREE_AFTER.get() > 0;
    }
    std::fs::File::open(file).is_err_and(|error| crate::native_patch::held_by_another(&error))
}

#[cfg(test)]
thread_local! {
    /// A file that counts as held (only Windows can hold one).
    pub(crate) static HELD: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    /// It is free when it was asked for so many times.
    static FREE_AFTER: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_file_that_is_held_is_asked_for_again_and_any_other_answer_counts_at_once() {
        for (refusals, held, asked, works) in
            [(0, true, 1, true), (2, true, 3, true), (99, true, 6, false), (1, false, 1, false)]
        {
            let count = AtomicUsize::new(0);
            let kind = if held { ErrorKind::ResourceBusy } else { ErrorKind::NotFound };
            let answer = patiently(Path::new("x"), || match count.fetch_add(1, Ordering::Relaxed) {
                at if at < refusals => Err(kind.into()),
                at => Ok(at),
            });
            assert_eq!((count.into_inner(), answer.is_ok()), (asked, works), "{refusals} {kind:?}");
            assert_eq!(answer.err().map(|error| error.kind()), (!works).then_some(kind));
        }
    }

    /// How many tries a file gets that stays held, one after the other in one operation, and what was waited in all.
    fn tries(files: &[&str]) -> (Vec<usize>, u64) {
        let tries = files.iter().map(|file| {
            let count = AtomicUsize::new(0);
            let read = || {
                count.fetch_add(1, Ordering::Relaxed);
                Err::<(), _>(ErrorKind::ResourceBusy.into())
            };
            assert!(patiently(Path::new(file), read).is_err());
            count.into_inner()
        });
        (tries.collect(), WAITED.with_borrow(|waited| waited.as_ref().unwrap().files.values().sum()))
    }

    #[test]
    fn an_operation_has_one_patience() {
        // a read: one second for all of them, also when it asks inside another read
        let read = one_wait(true);
        assert_eq!(tries(&["a", "a", "b"]), (vec![6, 1, 1], PATIENCE_MS));
        let inside = one_wait(true);
        assert_eq!(tries(&["c"]), (vec![1], PATIENCE_MS));
        drop(inside);
        assert_eq!(tries(&["c"]), (vec![1], PATIENCE_MS));
        drop(read);
        // what a file took that was free in the end is gone from the second, too (not "a", which has just been given up)
        let read = one_wait(true);
        let count = AtomicUsize::new(0);
        let answer = patiently(Path::new("d"), || match count.fetch_add(1, Ordering::Relaxed) {
            0..4 => Err(ErrorKind::ResourceBusy.into()),
            _ => Ok(()),
        });
        assert!(answer.is_ok());
        assert_eq!(tries(&["b"]), (vec![5], PATIENCE_MS));
        drop(read);
        // a write: one second for each
        let write = one_wait(false);
        assert_eq!(tries(&["a", "a", "b"]), (vec![6, 1, 6], 2 * PATIENCE_MS));
        drop(write);
        let read = no_wait();
        assert_eq!(tries(&["a"]), (vec![1], PATIENCE_MS));
        drop(read);
        assert!(WAITED.with_borrow(Option::is_none));
    }

    /// Guards inside each other have one second together. It is of this thread, and ends with the outermost guard, in a panic
    /// too.
    #[test]
    fn the_patience_of_libgit2_ends_with_its_guard() {
        let left = || {
            let left = set_patience(0);
            set_patience(left);
            (left, PATIENT.get())
        };
        let whole = if cfg!(windows) { PATIENCE_MS as u32 } else { 0 };
        let outer = patience();
        assert_eq!(left(), (whole, true));
        set_patience(whole / 2);
        drop(patience());
        assert_eq!(left(), (whole / 2, true));
        std::thread::scope(|scope| assert_eq!(scope.spawn(left).join().unwrap(), (0, false)));
        drop(outer);
        assert_eq!(left(), (0, false));
        let ended = std::panic::catch_unwind(|| {
            let _patience = patience();
            panic!("inside");
        });
        assert!(ended.is_err());
        assert_eq!(left(), (0, false));
    }

    /// An opening is several reads: only the first waits for a file that stays held. A write waits all the same.
    #[test]
    fn a_file_given_up_is_not_waited_for_by_the_next_read() {
        let (_, location) = checkout("given-up");
        let file = location.git_directory.join("HEAD");
        let tries = |file: &Path, together: bool| {
            let count = AtomicUsize::new(0);
            let wait = one_wait(together);
            let read = || {
                count.fetch_add(1, Ordering::Relaxed);
                Err::<(), _>(ErrorKind::ResourceBusy.into())
            };
            assert!(patiently(file, read).is_err());
            drop(wait);
            count.into_inner()
        };
        let waits = |together: bool| tries(&file, together);
        assert_eq!((waits(true), waits(true), waits(false), waits(true)), (6, 1, 6, 1));
        // another file has its own second
        assert_eq!(tries(&location.git_directory.join("config"), true), 6);
        assert_eq!(waits(true), 1);
        // F5 is a new question
        ask_anew(&location);
        assert_eq!((waits(true), waits(true)), (6, 1));
        // one read of the file that works ends it
        assert!(patiently(&file, || Ok(())).is_ok());
        assert_eq!((waits(true), waits(true)), (6, 1));
        // a read that works while the file is still held does not make it free
        hold(&location, Some("HEAD"));
        assert!(one_read(|| Some(location.clone()), || Ok(())).is_ok());
        assert_eq!(waits(true), 1);
        hold(&location, None);
        assert!(one_read(|| Some(location.clone()), || Ok(())).is_ok());
        assert_eq!(waits(true), 6, "it was free in between");
        ask_anew(&location);
        let _ = std::fs::remove_dir_all(location.worktree_path.unwrap());
    }

    /// The status reads of one opening, as the app makes them: each says that HEAD is held, and only the first waits for it.
    /// (The index is broken so that the reads fail.)
    #[test]
    fn only_the_first_status_of_an_opening_waits() {
        let test = "held_file::tests::only_the_first_status_of_an_opening_waits";
        crate::network_stage::in_own_process(test, || {
            const MANY: usize = 1_000_000;
            let (git, location) = checkout("opening");
            let index = location.git_directory.join("index");
            let good = std::fs::read(&index).unwrap();
            std::fs::write(&index, "no index").unwrap();
            hold(&location, Some("HEAD"));
            let looks = || {
                FREE_AFTER.set(MANY);
                let error = git.status_or_refusal(&location).unwrap_err();
                assert!(crate::busy(&error).is_some_and(|busy| busy.reason.contains("HEAD")), "{error:#}");
                MANY - FREE_AFTER.replace(usize::MAX)
            };
            let (first, second) = (looks(), looks());
            assert_eq!(first - second, crate::native_patch::BUSY_PAUSES_MS.len(), "{first}, {second}");
            git.wait_for_held_files_again(&location);
            assert_eq!(looks(), first, "F5");
            hold(&location, None);
            std::fs::write(&index, good).unwrap();
            assert!(git.status(&location).is_ok());
            let _ = std::fs::remove_dir_all(location.worktree_path.unwrap());
        });
    }

    /// A write begins when what it needs is free, and not before a second is over when it stays held.
    #[test]
    fn a_write_waits_before_it_begins() {
        let test = "held_file::tests::a_write_waits_before_it_begins";
        crate::network_stage::in_own_process(test, || {
            for name in ["HEAD", "refs/heads/main", "config"] {
                let (git, location) = checkout("before");
                hold(&location, Some(name));
                let file = location.git_directory.join(name);
                let waited = |file: &Path| {
                    WAITED.with_borrow(|waited| waited.as_ref().unwrap().files.get(file).copied().unwrap_or(0))
                };
                let write = |action: &dyn Fn()| {
                    git.in_write_lock(&location, crate::WriteKind::CreateBranch, &crate::Cancel::new(), None, || {
                        action();
                        Ok(())
                    })
                };
                FREE_AFTER.set(4);
                write(&|| assert!(!is_held(&file), "{name} is still held when the write begins")).unwrap();
                FREE_AFTER.set(usize::MAX);
                write(&|| assert_eq!(waited(&file), PATIENCE_MS, "{name}")).unwrap();
                // the app's own way to a new branch
                FREE_AFTER.set(4);
                git.create_branch(&location, "new").unwrap();
                assert_eq!(FREE_AFTER.get(), 0, "{name}");
                FREE_AFTER.set(usize::MAX);
                hold(&location, None);
                assert!(location.common_directory.join("refs/heads/new").is_file(), "{name}");
                let _ = std::fs::remove_dir_all(location.worktree_path.unwrap());
            }
        });
    }

    /// libgit2 did not wait for the file: the read is asked again when it is free, and is its own error when it stays held.
    #[test]
    fn a_read_that_failed_by_a_held_file_is_asked_again() {
        let (_, location) = checkout("again");
        let asked = |held: Option<&str>, error: fn() -> anyhow::Error, frees: bool| {
            hold(&location, held);
            let count = AtomicUsize::new(0);
            let answer = one_read(
                || {
                    FREE_AFTER.set(if frees { 3 } else { usize::MAX });
                    Some(location.clone())
                },
                || match count.fetch_add(1, Ordering::Relaxed) {
                    0 => Err(error()),
                    at => Ok(at),
                },
            );
            hold(&location, None);
            FREE_AFTER.set(usize::MAX);
            (answer.is_ok(), count.into_inner())
        };
        let refused = || unsupported_error("read it", "the upstream branch cannot be read");
        std::fs::create_dir_all(location.common_directory.join("refs/remotes/origin")).unwrap();
        std::fs::write(location.common_directory.join("refs/remotes/origin/main"), "x").unwrap();
        let tables = location.common_directory.join("reftable");
        std::fs::create_dir_all(&tables).unwrap();
        std::fs::write(tables.join("tables.list"), "one.ref\ntwo.ref\n").unwrap();
        let of_tables = ["reftable/tables.list", "reftable/two.ref"];
        for name in NAMES.into_iter().chain(["refs/remotes/origin/main"]).chain(of_tables) {
            assert_eq!(asked(Some(name), refused, true), (true, 2), "{name}");
        }
        assert_eq!(asked(Some("HEAD"), refused, false), (false, 1), "held for good");
        assert_eq!(asked(None, refused, false), (false, 1), "nothing is held");
        assert_eq!(asked(Some("HEAD"), || crate::cancel::Cancelled.into(), false), (false, 1), "no failure");
        let _ = std::fs::remove_dir_all(location.worktree_path.unwrap());
    }

    /// The readers of these files: a plain read there fails for a file that is held for a moment.
    #[test]
    fn references_head_configuration_and_index_are_read_patiently() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let readers = "cache_tree.rs index.rs layout.rs network_current.rs network_packed.rs object_id.rs ref_store.rs \
                       ref_store/files.rs ref_store/listing.rs ref_store/packed_order.rs ref_store/refs.rs ref_store/replaced.rs \
                       ref_store/stash_log.rs stash.rs submodule_details.rs";
        for file in readers.split_whitespace() {
            let text = std::fs::read_to_string(source.join(file)).unwrap().replace("\r\n", "\n");
            let code = text.split("#[cfg(test)]\nmod tests").next().unwrap();
            for (number, line) in code.lines().enumerate().filter(|(_, line)| !line.trim_start().starts_with("//")) {
                let plain = ["fs::read(", "fs::read_to_string(", "File::open("].iter().any(|read| line.contains(read));
                assert!(!plain, "{file}, line {}: {line}", number + 1);
            }
        }
    }

    /// A checkout with one commit; `HELD` names a file of its Git folder.
    fn checkout(name: &str) -> (crate::Git, RepositoryLocation) {
        let folder = std::env::temp_dir().join(format!("sgd-held-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut options = git2::RepositoryInitOptions::new();
        let _ = options.initial_head("main");
        let repo = git2::Repository::init_opts(&folder, &options).unwrap();
        let who = git2::Signature::new("A", "a@example.com", &git2::Time::new(1, 0)).unwrap();
        let tree = repo.find_tree(repo.index().unwrap().write_tree().unwrap()).unwrap();
        repo.commit(Some("HEAD"), &who, &who, "one", &tree, &[]).unwrap();
        repo.index().unwrap().write().unwrap();
        // (by hand: `Git::open` sets libgit2 up for one configuration in the whole process)
        let location = RepositoryLocation {
            common_directory: repo.path().to_path_buf(),
            git_directory: repo.path().to_path_buf(),
            worktree_path: Some(folder),
            is_bare: false,
        };
        (crate::Git::native([]), location)
    }

    fn hold(location: &RepositoryLocation, name: Option<&str>) {
        HELD.set(name.map(|name| location.git_directory.join(name)));
    }

    const NAMES: [&str; 5] = ["HEAD", "refs/heads/main", "packed-refs", "config", "index"];

    #[test]
    fn what_followed_from_a_held_file_is_told_by_its_name_and_a_real_fault_keeps_its_words() {
        let (_, location) = checkout("words");
        let system = std::io::Error::from_raw_os_error(32);
        for name in NAMES {
            hold(&location, Some(name));
            let sentence = sentence(name, "");
            let followed = [
                git_error(format!("fatal: {system}"), 128),
                git_error(format!("fatal: cannot read {name}: {system}"), 128),
                git_error(format!("fatal: could not open 'C:/r/.git/{name}': it is in use.\r\n"), 128),
                git_error(format!("fatal: reference '{name}' not found"), 128),
            ];
            for error in followed {
                assert_eq!(told(&location, error).to_string(), format!("fatal: {sentence}."));
            }
            let read =
                told(&location, unsupported_error("read it", "HEAD does not point to a commit (an unborn branch)"));
            assert_eq!(read.to_string(), format!("Simple Git Desktop can't read it yet: {sentence}."));
            for real in [
                "fatal: a branch named 'side' already exists".to_string(),
                format!("The branch was switched. a.txt could not be written ({system})"),
                format!("fatal: {name} was changed. The other files were not."),
            ] {
                let said = told(&location, git_error(real.clone(), 7));
                assert_eq!(said.to_string(), format!("{real}\nAlso {sentence}."));
                assert_eq!(said.downcast_ref::<GitError>().unwrap().exit_code, 7);
            }
            let kept = format!("fatal: {}", super::sentence(name, " Nothing was fetched."));
            assert_eq!(told(&location, git_error(kept.clone(), 128)).to_string(), kept);
            assert!(told(&location, crate::cancel::Cancelled.into()).is::<crate::cancel::Cancelled>());
        }
        hold(&location, None);
        assert_eq!(
            told(&location, git_error("fatal: reference 'HEAD' not found", 128)).to_string(),
            "fatal: reference 'HEAD' not found"
        );
        let _ = std::fs::remove_dir_all(location.worktree_path.unwrap());
    }

    /// The file is broken so that the operation fails, and counts as held.
    #[test]
    fn a_status_and_a_write_that_fail_name_the_held_file() {
        let test = "held_file::tests::a_status_and_a_write_that_fail_name_the_held_file";
        crate::network_stage::in_own_process(test, failing_operations_name_the_held_file);
    }

    fn failing_operations_name_the_held_file() {
        for name in NAMES {
            let (git, location) = checkout("wired");
            hold(&location, Some(name));
            let write = |error: anyhow::Error| {
                git.in_write_lock(&location, crate::WriteKind::Commit, &crate::Cancel::new(), None, || {
                    Err::<(), _>(error)
                })
            };
            let said = write(git_error(format!("fatal: reference '{name}' not found"), 128)).unwrap_err().to_string();
            assert_eq!(said, format!("fatal: {}.", sentence(name, "")));
            // an operation that works says nothing
            assert!(
                git.in_write_lock(&location, crate::WriteKind::Commit, &crate::Cancel::new(), None, || Ok(())).is_ok()
            );
            assert!(git.status(&location).is_ok(), "{name}");

            let index = location.git_directory.join("index");
            std::fs::write(&index, "no index").unwrap();
            let error = git.status_or_refusal(&location).unwrap_err();
            let busy = crate::errors::busy(&error).unwrap_or_else(|| panic!("{name}: {error:#}"));
            assert_eq!(busy.reason, format!("it holds {name} in the repository's folder open"));
            let shown = git.status_without_changes(&location, error);
            match name {
                "index" | "packed-refs" => {
                    let shown = shown.unwrap();
                    assert_eq!((shown.branch.as_deref(), shown.changes.len()), (Some("main"), 0));
                    assert!(shown.head.is_some());
                    let refused = shown.refused.unwrap();
                    assert!(
                        refused.contains("Another program") && refused.contains(&format!("holds {name}")),
                        "{refused}"
                    );
                }
                _ => assert!(crate::errors::busy(&shown.unwrap_err()).is_some(), "{name}"),
            }
            // a real fault, once nothing is held: refused with its own words, as before
            hold(&location, None);
            let refused = git.status_or_refusal(&location).unwrap().refused.unwrap();
            assert!(!refused.contains("nother program"), "{refused}");
            let other = busy_error("status", "the index changed while it was read");
            assert!(git.status_without_changes(&location, other).is_err());
            let _ = std::fs::remove_dir_all(location.worktree_path.unwrap());
        }
    }

    #[test]
    fn a_held_packed_refs_leaves_the_branch_and_never_makes_it_an_unborn_one() {
        let test = "held_file::tests::a_held_packed_refs_leaves_the_branch_and_never_makes_it_an_unborn_one";
        crate::network_stage::in_own_process(test, without_packed_refs);
    }

    /// The upstream is only in packed-refs, which cannot be read; the branch has a file of its own, or has none.
    fn without_packed_refs() {
        for has_file in [true, false] {
            let (_, location) = checkout("packed");
            let folder = &location.git_directory;
            let loose = folder.join("refs/heads/main");
            let id = std::fs::read_to_string(&loose).unwrap().trim().to_string();
            let packed = folder.join("packed-refs");
            std::fs::write(&packed, format!("{id} refs/heads/main\n{id} refs/remotes/origin/main\n")).unwrap();
            let config = std::fs::read_to_string(folder.join("config")).unwrap();
            let more = "[remote \"origin\"]\n\turl = x\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n\
                        [branch \"main\"]\n\tremote = origin\n\tmerge = refs/heads/main\n";
            std::fs::write(folder.join("config"), config + more).unwrap();
            if !has_file {
                std::fs::remove_file(&loose).unwrap();
            }
            #[cfg(unix)]
            std::fs::set_permissions(&packed, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
            if std::fs::read(&packed).is_ok() {
                return; // (an account that may read every file)
            }
            hold(&location, Some("packed-refs"));
            // (what a handle kept from before is not asked: there is none)
            let git = crate::Git::native([]);
            let busy = busy_error("status", "it holds packed-refs in the repository's folder open");
            match git.status_without_changes(&location, busy) {
                Ok(shown) => {
                    assert!(has_file, "a branch whose commit is not known: {shown:?}");
                    assert_eq!((shown.branch.as_deref(), shown.head), (Some("main"), Some(id)));
                    assert_eq!(shown.upstream.as_deref(), Some("origin/main"));
                    assert!(shown.refused.unwrap().contains("holds packed-refs"));
                }
                Err(error) => assert!(!has_file && crate::errors::busy(&error).is_some(), "{error:#}"),
            }
            let _ = std::fs::remove_dir_all(location.worktree_path.unwrap());
        }
    }
}
