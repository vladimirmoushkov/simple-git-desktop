//! The owned index lock ("index transaction"): the only way these writes change the index.
//!
//! What it does, and why (every point has a test in `tests/native_local_writes/` or in the wave-1 prototype tests):
//! - It takes `index.lock` with an exclusive create, the protocol Git uses, and only then reads the index (the one look
//!   before the lock only declines an index this engine cannot read, without creating a file), and holds the lock
//!   until the final rename. A competing Git or libgit2 writer fails cleanly meanwhile, and no update is lost. A lock
//!   somebody else holds is never removed, and a stale one is never deleted: the error names `index.lock`.
//! - The edits happen in a private copy of the index next to it (`index.sgd-<pid>-<n>`), not in the lock file itself:
//!   libgit2 writes through `<file>.lock`, which would put a second, unexplained `index.lock.lock` into the
//!   repository if a kill landed inside its write. The copy's own `.lock` has our name, never blocks Git, and files of
//!   that name older than an hour are swept at the next start. At the end the copy replaces `index.lock` and then
//!   `index`, so the lock file exists without a gap.
//! - A write that changes files of the checkout too makes that copy at its start: where the disk has no room for the index,
//!   it ends before the first file is changed. One that changes the index alone (stage, unstage, the index of a commit) edits
//!   in memory, and the file of that name is there from its end on (`begin_index_only`).
//! - It uses a fresh `Repository` per write, so no long-lived handle keeps an `Index` that points at a temporary file.
//! - The copy keeps the modification time of the index it was copied from: libgit2 judges "racily clean" entries
//!   against the file it opened.
//! - An index opened from a file other than `.git/index` has no settings (ignore case, file mode, symlinks all
//!   zero), and git2 cannot call `git_index_set_caps`. `stage` therefore applies Git's rules itself (`file_mode`
//!   and the case-insensitive alias rule; ASCII folding only, as Git does).
//! - The final renames are retried for a bounded time on Windows sharing violations (libgit2 retries 10 times).
//! - A missing index file is an empty index. An index libgit2 cannot read (a `link` split index, an `sdir` sparse
//!   index, an unknown mandatory extension) is declined *before* any file is created.
//! - In a sparse checkout an entry whose file is there loses its skip-worktree bit, as whenever Git reads its index.
//!   That alone is no reason to write the index (`only_bits_cleared`): a bit saved too early would show the file as
//!   deleted once it is gone again.

use super::capitals::Capitals;
use super::index_apart::Apart;
use super::kept_packs::KeptPacks;
use super::known_objects::Known;
use super::marks::{self, mark};
use super::proved_trees::Stamp;
use super::stored::Stored;
use super::worktree_writer::{self, Applied, MadeList, Stopped, Token};
use crate::errors::unsupported_error;
use crate::file_mode;
use crate::object_id::Format;
use anyhow::Result;
use git2::{Error, ErrorClass, ErrorCode, Index, IndexEntry, IndexTime, Oid, Repository};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

const ASSUME_VALID: u16 = 0x8000;
const MODE_FILE: u32 = 0o100644;
const MODE_EXEC: u32 = 0o100755;

/// The `core.*` switches that decide how Git turns a file into an index entry, and what of a file's stat data counts. An operation
/// reads them once: they are of one state of the settings, and no file asks for them again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub filemode: bool,
    pub symlinks: bool,
    pub ignorecase: bool,
    /// `core.trustctime`
    pub trust_ctime: bool,
    /// `core.checkstat` is not `minimal`: the change time, the owner and the inode count.
    pub check_stat: bool,
}

impl Settings {
    pub fn read(repo: &Repository) -> Settings {
        Settings::from(crate::config_value::as_they_are(repo).ok().as_ref())
    }

    /// Those of a snapshot the operation has.
    pub(super) fn of(config: &git2::Config) -> Settings {
        Settings::from(Some(config))
    }

    fn from(config: Option<&git2::Config>) -> Settings {
        let get = |key: &str, default: bool| config.and_then(|c| c.get_bool(key).ok()).unwrap_or(default);
        let check_stat = config.and_then(|c| c.get_string("core.checkstat").ok());
        Settings {
            filemode: get("core.filemode", true),
            symlinks: get("core.symlinks", true),
            ignorecase: get("core.ignorecase", false),
            trust_ctime: get("core.trustctime", true),
            check_stat: !check_stat.is_some_and(|value| value.eq_ignore_ascii_case("minimal")),
        }
    }
}

fn io_error(error: &std::io::Error) -> Error {
    Error::new(ErrorCode::GenericError, ErrorClass::Os, error.to_string())
}

/// Removes what the transaction created unless it was committed.
struct Guard {
    lock: PathBuf,
    work: PathBuf,
    done: bool,
    /// A test's "the process died at this step" (`set_failpoint`): the files stay, as they would.
    died: bool,
}

impl Guard {
    /// A named step of the transaction, where a test can make it fail or die.
    fn step(&mut self, name: &str) -> std::io::Result<()> {
        self.died = true;
        let result = super::failpoint(name);
        self.died = false;
        result
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if self.died {
            return;
        }
        let mut libgit2_lock = self.work.as_os_str().to_owned();
        libgit2_lock.push(".lock");
        let _ = std::fs::remove_file(libgit2_lock);
        let _ = std::fs::remove_file(&self.work);
        if !self.done {
            let _ = std::fs::remove_file(&self.lock);
        }
    }
}

/// The entries that adding a file pushes out of an index without a word, because a file and a folder cannot have one name: a
/// file at the name of a folder of the new path, and everything below the new path itself.
#[derive(Default)]
pub(crate) struct PushedOut {
    /// Folders looked at already: they are no files.
    folders: std::collections::HashSet<String>,
}

impl PushedOut {
    /// Those for `path`, as they are in `index` now.
    pub(crate) fn by(&mut self, index: &Index, path: &str) -> Vec<IndexEntry> {
        let mut found = Vec::new();
        let mut end = path.len();
        while let Some(at) = path[..end].rfind('/') {
            let folder = &path[..at];
            // (the folders above a known one are known too)
            if self.folders.contains(folder) {
                break;
            }
            match index.get_path(Path::new(folder), 0) {
                Some(entry) => {
                    found.push(entry);
                    break;
                }
                None => _ = self.folders.insert(folder.to_string()),
            }
            end = at;
        }
        let below = format!("{path}/");
        if let Ok(first) = index.find_prefix(below.as_str()) {
            found.extend(
                (first..index.len())
                    .map_while(|at| index.get(at))
                    .take_while(|entry| entry.path.starts_with(below.as_bytes()))
                    .filter(|entry| (entry.flags >> 12) & 3 == 0),
            );
        }
        found
    }
}

/// Whether the index has a conflict of the path in just this spelling. Then this is its name, whatever other names there are
/// that differ in capitals (`native_conflict_side.rs`).
fn has_conflict_as_spelled(index: &Index, path: &[u8]) -> bool {
    let Ok(name) = std::str::from_utf8(path) else { return false };
    (1..=3).any(|stage| index.get_path(Path::new(name), stage).is_some_and(|entry| entry.path == path))
}

/// Which blob Git would store for the bytes read from a path (see [`IndexTxn::smudge_racy`]).
pub type BlobIdOf<'a> = dyn FnMut(&Repository, &Index, &[u8], Vec<u8>, &IndexEntry) -> Option<git2::Oid> + 'a;

/// Whether Git stores these bytes of a file as they are, whatever the file's path (see [`IndexTxn::smudge_racy`]).
pub type AsItIs<'a> = &'a (dyn Fn(&[u8]) -> bool + Sync);

pub struct IndexTxn {
    /// The repository of the write, whose index is the locked copy as long as this lives.
    pub repo: Rc<Repository>,
    lent: Lent,
    pub(crate) ids: Format,
    pub index: Index,
    pub settings: Settings,
    guard: Guard,
    target: PathBuf,
    /// What was asked about names in other capitals (`core.ignorecase`).
    capitals: RefCell<Capitals>,
    /// The index file's bytes as they were when the transaction began (for "did anything change").
    before: Option<Vec<u8>>,
    /// The modification time (whole seconds) of the index file that was read: what Git calls the index's timestamp.
    index_seconds: Option<i64>,
    /// When entries lost their skip-worktree bit because their file is there (`sparse::clear_present`): the index as it
    /// is written with nothing else changed.
    cleared: Option<Vec<u8>>,
    /// Whether the racily clean entries have been looked at (`smudge_racy`).
    smudged: bool,
    /// Paths whose entries are about to be replaced: `smudge_racy` passes over them.
    leaving: std::collections::HashSet<Vec<u8>>,
    /// The racily clean entries it passed over: one that is still there at the write is compared then.
    passed: Vec<IndexEntry>,
    /// Paths this transaction entered from their files (`stage`, `stage_stored`, `mark_fresh`). The write does not
    /// compare these entries with their files again: they were made from them a moment ago.
    fresh: std::collections::HashSet<Vec<u8>>,
    /// After a refresh (`refresh::refresh_index`): the paths it did not find clean. The write looks at no others.
    unsure: Option<LookAgain>,
    /// Entries the refresh found clean by their content, whose file is so new that a later change can fall into the second
    /// the entry names: what the file looked like then.
    young: Vec<(Vec<u8>, git2::Oid, super::worktree_writer::Stat)>,
    /// What the index remembers of its trees was compared with the entries; every edit after that keeps it right.
    trees_proved: bool,
    in_place: InPlace,
    /// The file held what was read before the lock, every byte of it.
    as_seen: bool,
    /// What is known of the objects, when this write goes by it (`know_objects`).
    known: Option<Known>,
    /// The objects that this write has stored itself and entered, with the length of their files.
    stored: Vec<(git2::Oid, u64)>,
    /// The new packs whose contents only this write will name.
    packs: Option<KeptPacks>,
}

/// The repository has the locked copy for its index. Afterwards it reads the file again when it is asked for one: the copy is
/// gone by then.
struct Lent(Rc<Repository>);

impl Drop for Lent {
    fn drop(&mut self) {
        self.0.forget_index();
    }
}

/// Whether a transaction writes the index into its private copy when it begins.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FirstCopy {
    Made,
    LeftOut,
}

/// The entries that the write compares with their files after a refresh, when they are as new as the index.
pub(super) enum LookAgain {
    Only(std::collections::HashSet<Vec<u8>>),
    /// Not these, and none that a refresh leaves as it is.
    AllBut(std::collections::HashSet<Vec<u8>>),
}

impl LookAgain {
    fn holds(&self, entry: &git2::IndexEntryView<'_>) -> bool {
        const ASSUME_VALID: u16 = 0x8000;
        const LEFT_OUT: u16 = 0x4000;
        match self {
            LookAgain::Only(names) => names.contains(entry.path()),
            LookAgain::AllBut(names) => {
                entry.flags() & ASSUME_VALID == 0
                    && entry.flags_extended() & LEFT_OUT == 0
                    && !names.contains(entry.path())
            }
        }
    }
}

/// What the write knows of the file in the index's place.
enum InPlace {
    Unknown,
    /// It is the copy the index in memory was written to.
    Written,
    /// Nothing had changed: it holds `before`, and so does the index in memory.
    Same,
}

thread_local! {
    static BEFORE_LOCK: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
}

/// Test support: runs `hook` on this thread at the moment between the first look at the index and the creation of
/// `index.lock` of every [`IndexTxn::begin`] (a competing writer's chance to finish in between). `None` removes it.
#[doc(hidden)]
pub fn set_before_lock_hook(hook: Option<Box<dyn FnMut()>>) {
    BEFORE_LOCK.with(|slot| *slot.borrow_mut() = hook);
}

fn run_before_lock_hook() {
    // taken out while it runs, so a hook that starts another transaction cannot recurse into itself
    let taken = BEFORE_LOCK.with(|slot| slot.borrow_mut().take());
    if let Some(mut hook) = taken {
        hook();
        BEFORE_LOCK.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.is_none() {
                *slot = Some(hook);
            }
        });
    }
}

/// The private copies of the index and their locks (`index.sgd-<pid>-<n>`), and what `lock_file::write_whole` writes before
/// it renames (`<name>.sgd-<pid>-<n>`; without the number in earlier versions). The process that made it.
fn owner_of_a_leftover(name: &str) -> Option<u32> {
    let (file, rest) = name.split_once(".sgd-")?;
    let number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let (pid, count) = rest.split_once('-').unwrap_or((rest, "0"));
    let count = if file == "index" { count.strip_suffix(".lock").unwrap_or(count) } else { count };
    let known = ["index", "MERGE_HEAD", "MERGE_MODE", "MERGE_MSG", "ORIG_HEAD", "AUTO_MERGE"].contains(&file);
    if known && number(pid) && number(count) { pid.parse().ok() } else { None }
}

/// Removes what a process that ended has left: after a minute when this system says that it ended, which it can say for a
/// folder on a disk of its own only, and after an hour in any case.
fn sweep(git_dir: &Path) {
    const ENDED: u64 = 60;
    const ANY: u64 = 3600;
    let mut local: Option<bool> = None;
    let Ok(entries) = std::fs::read_dir(git_dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(super::left_name::SPARE) {
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        let Some(pid) = owner_of_a_leftover(&name) else { continue };
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        let Some(age) = old.map(|age| age.as_secs()) else { continue };
        let mut ended = || {
            *local.get_or_insert_with(|| super::lock_owner::volume_allows_recovery(git_dir))
                && !super::worktree_writer::process_alive(pid)
        };
        if age > ANY || age > ENDED && ended() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Whether the file at `path` holds `bytes` and nothing else. It is compared piece by piece: an index of a million entries
/// is more than 100 MB, and is not to be in memory twice. What cannot be read is not the same.
pub(super) fn holds_exactly(path: &Path, bytes: &[u8]) -> bool {
    compare_with(path, bytes).unwrap_or(false)
}

/// [`holds_exactly`], with the error when the file cannot be read.
fn compare_with(path: &Path, bytes: &[u8]) -> std::io::Result<bool> {
    let mut file = crate::held_file::open(path)?;
    let mut piece = vec![0u8; 256 * 1024];
    let mut rest = bytes;
    loop {
        match std::io::Read::read(&mut file, &mut piece) {
            Ok(0) => return Ok(rest.is_empty()),
            Ok(read) => match rest.strip_prefix(&piece[..read]) {
                Some(after) => rest = after,
                None => return Ok(false),
            },
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// The exclusive create of the lock and of the private copy. In the unit tests a path with a given folder name in it
/// answers "already exists" for a file that is not there, as some systems do behind a link.
fn create_new(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(test)]
    if phantom::applies(path) {
        return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
    }
    std::fs::OpenOptions::new().write(true).create_new(true).open(path)
}

/// The index as it was read before its lock is taken. A proof that is made with it and the transaction that follows
/// ([`IndexTxn::begin_in`]) share the one reading: under the lock the file is compared with these bytes, and read anew
/// when one of them differs.
pub(crate) struct SeenIndex {
    /// None: there is no such file.
    bytes: Option<Vec<u8>>,
    index: Index,
    /// What the index remembers of its trees was proved since it was read.
    trees_proved: bool,
}

impl SeenIndex {
    /// An index this engine cannot read is refused in the words of `operation`.
    pub(crate) fn read(repo: &Repository, operation: &str) -> Result<SeenIndex> {
        let ids = super::format_of(repo)?;
        let file = repo.path().join("index");
        Ok(match read_whole(&file, ids, operation)? {
            Some((bytes, index)) => {
                mark("index parsed");
                let trees_proved = super::proved_trees::holds(&file, ids, &bytes);
                SeenIndex { bytes: Some(bytes), index, trees_proved }
            }
            None => {
                SeenIndex { bytes: None, index: ids.new_index().map_err(|e| super::fatal(&e))?, trees_proved: false }
            }
        })
    }

    pub(crate) fn index(&self) -> &Index {
        &self.index
    }

    /// Whether the index is known to hold what `tree` does ([`super::index_tree::is_known_as`]). What it remembers of its trees
    /// is proved here; the transaction that goes on with this reading does not prove it again when it saves the index.
    pub(super) fn is_known_as(&mut self, repo: &Repository, tree: git2::Oid) -> Result<bool, Error> {
        if !self.trees_proved {
            super::index_tree::forget_if_wrong(repo, &mut self.index)?;
            self.trees_proved = true;
        }
        super::index_tree::is_known_as(repo, &self.index, tree)
    }

    /// What tells the file these entries were read from. None without a file, and where nothing tells it.
    pub(super) fn stamp(&self, ids: Format) -> Option<Stamp> {
        Stamp::of(ids, self.bytes.as_ref()?)
    }

    /// Whether the index file of `repo` holds these bytes, every one of them. (Its size and its times would not do.)
    pub(super) fn is_still_there(&self, repo: &Repository) -> bool {
        self.bytes.as_ref().is_some_and(|bytes| holds_exactly(&repo.path().join("index"), bytes))
    }

    /// Whether a reading of the bytes gives this index, entry by entry. (Debug builds ask, and tests.)
    fn is_what_its_bytes_say(&self, ids: Format) -> bool {
        let all = |index: &Index| -> Vec<_> {
            let of = |e: IndexEntry| {
                let stat = (e.ctime, e.mtime, e.dev, e.ino, e.uid, e.gid, e.file_size);
                (e.path, e.id, e.mode, e.flags, e.flags_extended & (INTENT_TO_ADD | 0x4000), stat)
            };
            index.iter().map(of).collect()
        };
        let read = || {
            let mut index = ids.new_index().ok()?;
            index.read_from(&mut self.bytes.clone()?).ok()?;
            Some(index)
        };
        read().is_some_and(|read| all(&read) == all(&self.index))
    }
}

fn unreadable(operation: &str, e: &Error) -> anyhow::Error {
    let why = match super::refused_index(e) {
        Some(why) => why.to_string(),
        None => format!("the index cannot be read by this engine ({})", e.message()),
    };
    unsupported_error(operation.to_string(), format!("{why}; nothing was changed"))
}

/// The bytes of the index file `target` and the index they are (one reading for both), or None when it is not there.
fn read_whole(target: &Path, ids: Format, operation: &str) -> Result<Option<(Vec<u8>, Index)>> {
    match crate::held_file::read(target) {
        Ok(mut bytes) => {
            let mut index = ids.new_index().map_err(|e| unreadable(operation, &e))?;
            index.read_from(&mut bytes).map_err(|e| unreadable(operation, &e))?;
            Ok(Some((bytes, index)))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(crate::errors::git_error(format!("fatal: {e}"), 128)),
    }
}

impl IndexTxn {
    /// Takes `index.lock` of the checkout at `dir` and opens its index from a private copy. `operation` names the
    /// write in the errors ("commit"). A lock somebody else holds is `LockHeld`; nothing is changed then.
    ///
    /// It opens the repository, with all its settings: for a checkout that was just made. A write that has its repository
    /// already gives it to [`IndexTxn::begin_in`].
    pub fn begin(dir: &Path, operation: &str) -> Result<IndexTxn> {
        // The checkout is opened by the folder it really is in: a junction or a folder link in its path would make
        // every file made below (`index.lock`, the private copy) fail as "exists" on systems that answer so, and
        // libgit2's own lock files the same.
        let dir = super::resolved_folder(dir);
        let repo =
            Repository::open(&dir).map_err(|e| crate::errors::git_error(format!("fatal: {}", e.message()), 128))?;
        IndexTxn::begin_with(Rc::new(repo), operation, None, FirstCopy::Made)
    }

    /// [`IndexTxn::begin`] with the repository of this write (opened by the folder the checkout really is in, as
    /// `open_for_write` does): the settings are those the write began with. What it holds of the index is not used, and until
    /// the transaction ends its index is the locked copy. `seen`: the index as it was read a moment ago, which saves the first
    /// of two readings.
    pub(crate) fn begin_in(repo: &Rc<Repository>, operation: &str, seen: Option<SeenIndex>) -> Result<IndexTxn> {
        IndexTxn::begin_with(Rc::clone(repo), operation, seen, FirstCopy::Made)
    }

    /// [`IndexTxn::begin_in`] for a write that changes no file of the checkout. The index is copied to the disk only when it is
    /// written: without room for it nothing has changed by then. (A write that moves files has to know that before the first.)
    pub(crate) fn begin_index_only(repo: &Rc<Repository>, operation: &str) -> Result<IndexTxn> {
        IndexTxn::begin_with(Rc::clone(repo), operation, None, FirstCopy::LeftOut)
    }

    fn begin_with(
        repo: Rc<Repository>,
        operation: &str,
        seen: Option<SeenIndex>,
        first_copy: FirstCopy,
    ) -> Result<IndexTxn> {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        // (a checkout that this write has just made, or that of a submodule, was not opened by `open_for_write`)
        if !super::sharing::knows(&repo) {
            let config = repo.config().map_err(|e| super::fatal(&e))?;
            super::sharing::read(&repo, &config, operation)?;
        }
        let ids = super::format_of(&repo)?;
        let git_dir = repo.path().to_path_buf();
        let target = git_dir.join("index");
        let lock = git_dir.join("index.lock");
        let unreadable = |e: &Error| unreadable(operation, e);
        // A first look, before any file is created: an index this engine cannot read is declined without a trace.
        let (first, mut trees_proved) = match seen {
            Some(SeenIndex { bytes, index, trees_proved }) => (bytes.map(|bytes| (bytes, index)), trees_proved),
            None => (read_whole(&target, ids, operation)?, false),
        };
        mark("index read");
        run_before_lock_hook();
        match super::lock_file::create_exclusive_with(&lock, create_new) {
            Ok(file) => drop(file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(super::lock_error_in(&git_dir, operation, "index.lock"));
            }
            Err(e) => return Err(crate::errors::git_error(format!("fatal: unable to create index.lock: {e}"), 128)),
        }
        let work = git_dir.join(format!(
            "index.sgd-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        // From here on the guard removes what we created on any failure.
        let mut guard = Guard { lock, work: work.clone(), done: false, died: false };
        guard.step("index:locked").map_err(|e| io_anyhow(&e))?;
        mark("index.lock made");
        // (with the lock ours, no other write that is still running has a private copy here)
        sweep(&git_dir);
        mark("leftovers looked for");
        // The index is read now that the lock is ours: a `git add` or `git pull` that finished before this point is part
        // of what we edit, and nobody can change the file until we are done.
        // (The same bytes as at the first look, every one of them, need not be read as an index again. Its size, its times and
        // its checksum would not do: with `index.skipHash` the checksum is zero in every index.)
        let as_seen = first.as_ref().is_some_and(|(bytes, _)| holds_exactly(&target, bytes));
        let read = match first {
            Some(read) if as_seen => Some(read),
            first => {
                drop(first);
                trees_proved = false;
                read_whole(&target, ids, operation)?
            }
        };
        mark("index compared under the lock");
        let (before, parsed) = read.unzip();
        trees_proved |= before.as_ref().is_some_and(|bytes| super::proved_trees::holds(&target, ids, bytes));
        // (a file with the name of the copy is not ours to write over: making the copy says so)
        let is_copied = first_copy == FirstCopy::Made || work.symlink_metadata().is_ok();
        if let Some(bytes) = before.as_ref().filter(|_| is_copied) {
            let file = super::lock_file::create_exclusive(&work).map_err(|e| io_anyhow(&e))?;
            // The copy is as new as this moment on purpose. libgit2 smudges the racily clean entries when it writes an index
            // that belongs to a repository, and it does so by comparing each of their files with its object through the
            // diff machinery (2.8 ms an entry here; every entry of a checkout that was just switched is racy). The copy
            // keeping the original's time (as an earlier version gave it) made them all racy for libgit2, on top of
            // `smudge_racy`, which does what Git does with the original's time and reads a file only when its stat
            // data still match.
            crate::written::finish(file, bytes, &work).map_err(|e| io_anyhow(&e))?;
        }
        mark("copy written");
        let index_seconds = before
            .as_ref()
            .and_then(|_| std::fs::metadata(&target).and_then(|m| m.modified()).ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);
        let cleared = match &before {
            Some(bytes) => super::sparse::clear_present(&repo, ids, bytes, operation)?,
            None => None,
        };
        if let Some(bytes) = &cleared {
            crate::written::write(&work, bytes).map_err(|e| io_anyhow(&e))?;
        }
        let mut index = match parsed {
            // (without the file libgit2 has no time of it, and takes no entry for as new as the index: `smudge_racy` does that)
            Some(mut index) if cleared.is_none() => index.set_path(&work, !is_copied).map(|()| index),
            _ => {
                trees_proved = false;
                ids.open_index(&work)
            }
        }
        .map_err(|e| unreadable(&e))?;
        repo.set_index(&mut index).map_err(|e| unreadable(&e))?;
        let lent = Lent(Rc::clone(&repo));
        mark("copy opened");
        let settings = Settings::read(&repo);
        let mut txn = IndexTxn {
            repo,
            lent,
            ids,
            index,
            settings,
            guard,
            target,
            capitals: Default::default(),
            before,
            index_seconds,
            cleared: None,
            smudged: false,
            leaving: Default::default(),
            passed: Vec::new(),
            fresh: Default::default(),
            unsure: None,
            young: Vec::new(),
            trees_proved,
            in_place: InPlace::Unknown,
            as_seen,
            known: None,
            stored: Vec::new(),
            packs: None,
        };
        if cleared.is_some() {
            let kept = txn.write_unscanned().map_err(|e| unreadable(&e))?;
            txn.cleared = Some(txn.bytes_of_copy(kept).map_err(|e| unreadable(&e))?);
        }
        Ok(txn)
    }

    /// Whether the index is the one that was read before the lock was taken: what was found out about that one holds.
    pub(super) fn is_as_seen(&self) -> bool {
        self.as_seen
    }

    /// Whether all this transaction did was take skip-worktree bits off entries whose files are there. The caller then
    /// does not write the index: a bit saved too early would show the file as deleted once it is gone again. Ask before
    /// the racily clean entries are compared: a size that the comparison sets to 0 would count as a change. With
    /// `entries`, a difference after the entries (a cached tree that was dropped) does not count.
    pub(super) fn only_bits_cleared(&mut self, entries: bool) -> Result<bool, Error> {
        let Some(unchanged) = self.cleared.take() else { return Ok(false) };
        self.write_unscanned()?;
        let now = std::fs::read(&self.guard.work).map_err(|e| io_error(&e))?;
        let same = now == unchanged || (entries && super::sparse::same_entries(self.ids, &unchanged, &now));
        self.cleared = Some(unchanged);
        Ok(same)
    }

    /// `begin`, retrying only while the lock is held by somebody else, for at most `budget`. A lock that outlives the
    /// budget is reported, never removed.
    pub fn begin_retry(dir: &Path, operation: &str, budget: Duration) -> Result<IndexTxn> {
        let started = Instant::now();
        loop {
            match IndexTxn::begin(dir, operation) {
                Err(e) if super::lock_held(&e).is_some() && started.elapsed() < budget => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                other => return other,
            }
        }
    }

    pub fn lock_path(&self) -> &Path {
        &self.guard.lock
    }

    /// The path of the index file this transaction will replace.
    pub fn index_path(&self) -> &Path {
        &self.target
    }

    /// Whether the index file's bytes differ from what the transaction started with (nothing is written until
    /// `commit`; this answers after the edits, for "did this write change the index file").
    pub fn bytes_before(&self) -> Option<&[u8]> {
        self.before.as_deref()
    }

    /// With `core.ignorecase`: whether the index has the file `path` under a name that differs only in capitals (A to Z).
    pub(crate) fn has_in_other_capitals(&self, path: &str) -> Result<bool, Error> {
        let has_it = || Ok(self.capitals.borrow_mut().spelled(&self.index, path.as_bytes())?.file.is_some());
        if self.settings.ignorecase { has_it() } else { Ok(false) }
    }

    /// Stage `paths` of the working tree the way `git add` does, after refusing (by name, with nothing staged) any
    /// path that has a `filter` or a `working-tree-encoding`: a clean filter such as Git LFS's must run, and it does
    /// not here. The content goes through the shared converter and the blobs are stored by worker threads
    /// (`staging::stage_files`); [`IndexTxn::stage`] itself does not look at attributes.
    pub fn stage_paths(&mut self, git: &crate::Git, operation: &str, paths: &[&str]) -> anyhow::Result<()> {
        let rules = super::staging::StashRules::IndexWithout(&[]);
        let cancel = crate::Cancel::new();
        let reading = crate::lfs::store::Reading::new(&cancel);
        let storing = super::staging::Storing::new(&reading, None);
        self.stage_paths_with(git, operation, paths, rules, &storing, &cancel)
    }

    /// What [`IndexTxn::stage_paths_with`] would refuse, with nothing staged (filters, encodings, `core.safecrlf=true`
    /// round trips): for an operation that must fail on a later group of files before it stages an earlier one.
    pub(crate) fn check_paths(
        &mut self,
        git: &crate::Git,
        operation: &str,
        paths: &[&str],
        rules: super::staging::StashRules,
        cancel: &crate::Cancel,
    ) -> anyhow::Result<()> {
        let workdir = self.repo.workdir().map(super::resolved_folder).ok_or_else(|| {
            crate::errors::unsupported_error(operation.to_string(), "the repository has no working folder".to_string())
        })?;
        super::staging::check_files(self, git, operation, &workdir, paths, rules, cancel)
    }

    /// [`IndexTxn::stage_paths`] that stops between files when `cancel` is cancelled: the entries made so far are in
    /// the transaction's memory only, so dropping it leaves the index file and the lock as they were.
    pub(crate) fn stage_paths_with(
        &mut self,
        git: &crate::Git,
        operation: &str,
        paths: &[&str],
        rules: super::staging::StashRules,
        storing: &super::staging::Storing,
        cancel: &crate::Cancel,
    ) -> anyhow::Result<()> {
        let workdir = self.repo.workdir().map(super::resolved_folder).ok_or_else(|| {
            crate::errors::unsupported_error(operation.to_string(), "the repository has no working folder".to_string())
        })?;
        super::staging::stage_files(self, git, operation, &workdir, paths, rules, storing, cancel)
    }

    /// Stage a path of the working tree the way `git add` does.
    pub fn stage(&mut self, relative: &str) -> Result<(), Error> {
        let (existing, path) = self.meant(relative)?;
        // `git add` does not even look at an assume-unchanged file.
        if let Some(entry) = &existing
            && entry.flags & ASSUME_VALID != 0
        {
            return Ok(());
        }
        let special = self.repo.workdir().and_then(|workdir| std::fs::symlink_metadata(workdir.join(&path)).ok());
        if special.is_some_and(|found| crate::native_ignore::is_special(&found.file_type())) {
            // (libgit2 would open it, and a pipe has no end)
            return Err(Error::from_str(&format!("{path} is not a file")));
        }
        let before = self.index.len();
        self.index.add_path(Path::new(&path))?;
        let Some(mut entry) = self.index.get_path(Path::new(&path), 0) else { return Ok(()) };
        let wanted = file_mode::staged(self.settings, existing.as_ref().map(|e| e.mode), entry.mode);
        if wanted != entry.mode {
            entry.mode = wanted;
            self.index.add(&entry)?;
        }
        if let Some(entry) = self.index.get_path(Path::new(&path), 0)
            && entry.mode & 0o170000 != 0o160000
        {
            self.fresh.insert(entry.path.clone());
        }
        self.capitals.get_mut().entered(before, &self.index, path.as_bytes());
        Ok(())
    }

    /// `stage`, for a file whose blob `id` the caller has already stored (read, converted, written): `stat` is the
    /// file's own `symlink_metadata` (a regular file). The entry gets the file's stat data and the mode, the case
    /// spelling and the symbolic-link rules of `stage`, but libgit2 does not look at the file again: its per-file
    /// attribute and ignore lookups cost about 4 ms each on Windows, ten times the time of reading and hashing it.
    /// A conflicted path is resolved by it.
    ///
    /// An object that this process has just written ([`Stored`]) is not opened for the question whether it is there and a blob:
    /// its name is looked for. When that is gone the index asks as always, and refuses it (test
    /// `an_object_that_vanishes_before_the_index_names_it_stops_the_staging`).
    pub(crate) fn stage_stored(&mut self, relative: &str, blob: Stored, stat: &std::fs::Metadata) -> Result<(), Error> {
        let (existing, name) = self.meant(relative)?;
        if let Some(entry) = &existing
            && entry.flags & ASSUME_VALID != 0
        {
            return Ok(());
        }
        let before = self.index.len();
        if existing.is_none() {
            // `git add` of a conflicted path resolves it: the stages go to the resolve-undo extension, as libgit2's
            // `add_bypath` (and `remove_bypath`) do.
            if (1..=3).any(|stage| self.index.get_path(Path::new(&name), stage).is_some()) {
                self.index.remove_path(Path::new(&name))?;
            }
        }
        let from_stat = if file_is_executable(stat) { MODE_EXEC } else { MODE_FILE };
        let mut entry = stat_entry(stat, blob.id());
        entry.mode = file_mode::staged(self.settings, existing.as_ref().map(|e| e.mode), from_stat);
        entry.path = name.into_bytes();
        self.fresh.insert(entry.path.clone());
        if self.needs_no_look(blob)? {
            self.index.add_written(&entry)?;
        } else {
            self.index.add(&entry).map_err(|error| not_usable(relative, blob.id(), error))?;
        }
        self.capitals.get_mut().entered(before, &self.index, &entry.path);
        Ok(())
    }

    /// Whether the object of `blob` is there and whole without a look into it.
    fn needs_no_look(&mut self, blob: Stored) -> Result<bool, Error> {
        let id = blob.id();
        if blob.is_in_a_pack() || self.known.is_none() {
            return Ok((blob.is_in_a_pack() || blob.is_written()) && self.repo.odb()?.exists(id));
        }
        let Some(known) = &self.known else { return Ok(false) };
        if blob.is_written()
            && let Some(length) = known.length(id)
        {
            self.stored.push((id, length));
            return Ok(true);
        }
        let is_whole = known.is_whole(id);
        if !is_whole {
            known.note_look(id);
        }
        Ok(is_whole)
    }

    /// From here on an object that this process knows to be whole is entered without a look into it ([`known_objects`]).
    ///
    /// [`known_objects`]: super::known_objects
    pub(super) fn know_objects(&mut self) {
        self.known = Known::of(&self.repo);
    }

    /// These packs are kept until this write has come to its end, one way or the other.
    pub(super) fn keep_packs(&mut self, packs: Option<KeptPacks>) {
        self.packs = packs;
    }

    pub(super) fn known_objects(&self) -> Option<Known> {
        self.known.clone()
    }

    /// For the end of the write: the objects that it has stored are known from then on. Dropped when the write fails.
    pub(super) fn stored_objects(&mut self) -> impl FnOnce() + use<> {
        let (known, stored) = (self.known.clone(), std::mem::take(&mut self.stored));
        move || {
            if let Some(known) = known {
                known.add(stored);
            }
        }
    }

    /// Enters `entries` (ids that are known to be in the object store, such as the entries of HEAD's tree) in the index
    /// as they are, each under just the name it has, also with `core.ignorecase` and beside other spellings of it. `Index::add`
    /// of an index that belongs to a repository looks each id up in the object store (libgit2's `git_object__is_valid`), which
    /// reads a loose object's header and costs about a millisecond a file, and much more when the object was not read before; an
    /// index with no repository does not look. So many entries are added while no repository owns the index. Not for a handful of
    /// entries.
    pub fn add_trusted(&mut self, entries: &[IndexEntry]) -> Result<(), Error> {
        // id-lint: a count of entries
        if entries.len() >= 64 {
            return self.without_repository(|index| entries.iter().try_for_each(|entry| index.add(entry)));
        }
        for entry in entries {
            let before = self.index.len();
            self.index.add(entry)?;
            self.capitals.get_mut().entered(before, &self.index, &entry.path);
        }
        Ok(())
    }

    /// Marks `paths` up to date: entries the caller has just filled from the files it wrote and stat-ed itself (a
    /// switch's writer), as Git marks the entries of a checkout. The write does not look at them again, so a file whose
    /// content Git converts on its way in (line ends, filters) keeps the size the file has.
    pub fn mark_fresh(&mut self, paths: impl IntoIterator<Item = Vec<u8>>) {
        self.fresh.extend(paths);
    }

    /// Only `Index::add_path`: what an index with no settings does by itself (the negative control of the tests).
    pub fn stage_raw(&mut self, relative: &str) -> Result<(), Error> {
        self.index.add_path(Path::new(relative))
    }

    /// Stage the deletion of a path (case-insensitive when `core.ignorecase` says so).
    pub fn stage_delete(&mut self, relative: &str) -> Result<(), Error> {
        let path = match self.meant(relative)? {
            (Some(_), name) => name,
            (None, _) => relative.to_string(),
        };
        let before = self.index.len();
        self.index.remove_path(Path::new(&path))?;
        self.capitals.get_mut().removed(before, &self.index);
        Ok(())
    }

    /// `update-index --chmod`: the entry keeps its id, only the mode changes.
    pub fn stage_mode(&mut self, relative: &str, executable: bool) -> Result<(), Error> {
        let mut entry =
            self.index.get_path(Path::new(relative), 0).ok_or_else(|| Error::from_str("not in the index"))?;
        entry.mode = if executable { MODE_EXEC } else { MODE_FILE };
        self.index.add(&entry)
    }

    /// Unstage one path: its entry becomes the one in HEAD's tree, or disappears when HEAD has none.
    pub fn unstage(&mut self, relative: &str) -> Result<(), Error> {
        let path = match self.meant(relative)? {
            (Some(_), name) => name,
            (None, _) => relative.to_string(),
        };
        let tree = match self.repo.head() {
            Ok(head) => Some(head.peel_to_tree()?),
            Err(e) if e.code() == ErrorCode::UnbornBranch => None,
            Err(e) => return Err(e),
        };
        let before = self.index.len();
        match tree.as_ref().map(|t| t.get_path(Path::new(&path))) {
            Some(Ok(found)) => {
                let entry = IndexEntry {
                    ctime: IndexTime::new(0, 0),
                    mtime: IndexTime::new(0, 0),
                    dev: 0,
                    ino: 0,
                    mode: found.filemode() as u32,
                    uid: 0,
                    gid: 0,
                    file_size: 0,
                    id: found.id(),
                    flags: 0,
                    flags_extended: 0,
                    path: path.as_bytes().to_vec(),
                };
                self.index.add(&entry)?;
                self.capitals.get_mut().entered(before, &self.index, path.as_bytes());
            }
            Some(Err(e)) if e.code() != ErrorCode::NotFound => return Err(e),
            _ => {
                self.index.remove_path(Path::new(&path))?;
                self.capitals.get_mut().removed(before, &self.index);
            }
        }
        Ok(())
    }

    /// The stage-0 entry for `relative`, and the name under which it goes into the index. That is its own, or with `core.ignorecase`
    /// the one that differs only in capitals: of the file, else of the folders above it, so that one folder is not listed under
    /// two spellings.
    fn meant(&self, relative: &str) -> Result<(Option<IndexEntry>, String), Error> {
        let text = |name: Vec<u8>| String::from_utf8(name).map_err(|error| Error::from_str(&error.to_string()));
        if super::path_rules::is_invalid_name(relative.as_bytes(), cfg!(windows)) || relative.contains('\0') {
            // (in the words of the index when it refuses an entry)
            let said = format!("invalid path: '{}'", relative.escape_debug());
            return Err(Error::new(git2::ErrorCode::GenericError, git2::ErrorClass::Index, said));
        }
        if let Some(entry) = self.index.get_path(Path::new(relative), 0) {
            // (an index that ignores capitals gives the other name; a conflict in just this one counts before it)
            let is_other = entry.path != relative.as_bytes() && self.settings.ignorecase;
            if !is_other || !has_conflict_as_spelled(&self.index, relative.as_bytes()) {
                let name = text(entry.path.clone())?;
                return Ok((Some(entry), name));
            }
            return Ok((None, relative.to_string()));
        }
        if !self.settings.ignorecase || has_conflict_as_spelled(&self.index, relative.as_bytes()) {
            return Ok((None, relative.to_string()));
        }
        let spelled = self.capitals.borrow_mut().spelled(&self.index, relative.as_bytes())?;
        if let Some(name) = spelled.file {
            let name = text(name)?;
            let entry = self.index.get_path(Path::new(&name), 0);
            return Ok((entry, name));
        }
        Ok((None, text(spelled.below_known_folders(relative.as_bytes()))?))
    }

    /// Run before an index is written: an entry whose file was last
    /// modified in the same second as the index file that was read, or later, may have been edited again within the
    /// resolution of the file system and still look unchanged (same size, same time) to a Git that compares whole
    /// seconds (Git for Windows does). If the file's content differs from the entry's blob, the entry's size becomes 0,
    /// which no real file has, so that every later `status`, `diff` or `commit -a` looks at the content. An entry
    /// whose file holds what the entry holds keeps its size; one whose file cannot be read is smudged.
    ///
    /// The files are read by several threads, each file once. One that `as_it_is` says is stored as its bytes are is also
    /// hashed there. For every other one `blob_id` answers, on this thread.
    ///
    /// `blob_id` answers which blob Git would store for `bytes` read from `path` (None: it cannot be told here); the
    /// default, [`IndexTxn::smudge_racy_raw`], hashes the bytes as they are, which smudges a file that Git converts
    /// on its way in (line ends) even when its converted content equals the entry's: harmless, only slower.
    ///
    /// Every write applies the seconds rule: `commit` and `commit_if_changed` call the raw variant when this one has
    /// not run, so no caller can skip it. A writer that works on files Git converts (line ends, filters) should call
    /// this one itself before it commits, with the conversion, so that its entries keep their size when the converted
    /// content equals the entry's. An entry marked assume-unchanged is smudged too when its file holds something else,
    /// as in Git's index (test `a_racy_assume_unchanged_entry_is_smudged_like_git_does`, tests/native_staging).
    pub fn smudge_racy(&mut self, as_it_is: AsItIs<'_>, blob_id: &mut BlobIdOf<'_>) -> Result<(), Error> {
        // (what the write did itself, so that the next mark holds this look and nothing else)
        mark("index edited");
        self.smudged = true;
        let (Some(seconds), Some(workdir)) = (self.index_seconds, self.repo.workdir().map(Path::to_path_buf)) else {
            return Ok(());
        };
        let mut candidates: Vec<IndexEntry> = Vec::new();
        for entry in self.index.views()?.iter() {
            let stage = (entry.flags() >> 12) & 3;
            let mode = entry.mode() & 0o170000;
            if stage != 0
                || entry.file_size() == 0
                || i64::from(entry.mtime().seconds()) < seconds
                || entry.flags_extended() & INTENT_TO_ADD != 0
                || mode == 0o160000
            {
                continue;
            }
            // Left out: what a refresh found clean, and what this transaction entered from its file. Comparing their
            // bytes as they are would give a converted file size 0, which Git's index does not show (tests
            // `a_switch_refreshes_the_index_as_git_does` and
            // `the_files_a_switch_wrote_keep_their_size_in_the_index_like_git_does`).
            if self.unsure.as_ref().is_some_and(|unsure| !unsure.holds(&entry)) {
                continue;
            }
            if self.fresh.contains(entry.path()) {
                continue;
            }
            if self.leaving.contains(entry.path()) {
                self.passed.push(entry.to_entry());
                continue;
            }
            candidates.push(entry.to_entry());
        }
        self.compare_racy(&workdir, candidates, as_it_is, blob_id)
    }

    /// The paths of a move that gives each of them another entry, or none: comparing a racily clean entry of theirs with
    /// its file is of no use. One that is there unchanged when the index is written is compared before that.
    pub(super) fn leaving(&mut self, paths: &[&str]) {
        self.leaving = paths.iter().map(|path| path.as_bytes().to_vec()).collect();
    }

    /// Size 0 for the entries of `candidates` whose files hold something else ([`IndexTxn::smudge_racy`]).
    fn compare_racy(
        &mut self,
        workdir: &Path,
        candidates: Vec<IndexEntry>,
        as_it_is: AsItIs<'_>,
        blob_id: &mut BlobIdOf<'_>,
    ) -> Result<(), Error> {
        if candidates.is_empty() {
            return Ok(());
        }
        // (a change time that the settings leave out must not pass for a change every status sees)
        let Settings { trust_ctime, check_stat, filemode, .. } = self.settings;
        let counts = Counts { change_time: trust_ctime && check_stat, executable: filemode && !cfg!(windows) };
        let looking = Looking { workdir, counts, ids: self.ids, as_it_is };
        let same = looking.at_each(&candidates, |entry, bytes| {
            blob_id(&self.repo, &self.index, &entry.path, bytes, entry) == Some(entry.id)
        });
        let smudge: Vec<IndexEntry> =
            candidates.into_iter().zip(same).filter(|(_, same)| !same).map(|(entry, _)| entry).collect();
        if smudge.is_empty() {
            return Ok(());
        }
        // Git only writes the size 0. An index that belongs to a repository looks the entry's blob up in the object
        // store when it is added and refuses it when the blob is not there, which would leave the entry "clean" with an
        // edit behind it: the entries are replaced in an index with no repository (the same one the write uses), and a
        // failure is the write's failure, never a clean entry.
        self.without_repository(|index| {
            for mut entry in smudge {
                entry.file_size = 0;
                // (the entry exists and keeps its path, so adding it only replaces it)
                index.add(&entry)?;
            }
            Ok(())
        })
    }

    /// The modification time (whole seconds) of the index file that was read.
    pub(super) fn index_seconds(&self) -> Option<i64> {
        self.index_seconds
    }

    /// Replaces entries that exist with the same ones holding other stat data (no object is looked up).
    pub(super) fn replace_entries(&mut self, entries: Vec<IndexEntry>) -> Result<(), Error> {
        if entries.is_empty() {
            return Ok(());
        }
        self.without_repository(|index| entries.iter().try_for_each(|entry| index.add(entry)))
    }

    /// What a refresh leaves for the write of the index to look at (see the fields).
    pub(super) fn refreshed(&mut self, unsure: LookAgain) {
        self.unsure = Some(unsure);
    }

    /// The same, of the entries that were found clean by their content.
    pub(super) fn look_at_young(&mut self, young: Vec<(Vec<u8>, git2::Oid, super::worktree_writer::Stat)>) {
        self.young = young;
    }

    /// Size 0 for an entry the refresh found clean and whose file was changed since, when the entry would hide it.
    fn smudge_young(&mut self) -> Result<(), Error> {
        let Some(workdir) = self.repo.workdir().map(Path::to_path_buf) else { return Ok(()) };
        let mut changed = Vec::new();
        for (path, id, before) in std::mem::take(&mut self.young) {
            let Some(path) = crate::paths::from_bytes(&path) else { continue };
            let Some(mut now) = self.index.get_path(&path, 0) else { continue };
            // (the move may have given the path another entry)
            let same_entry = now.id == id && now.file_size == before.size && now.mtime.seconds() == before.mtime.0;
            if same_entry
                && let Ok(meta) = std::fs::symlink_metadata(workdir.join(&path))
                && super::worktree_writer::stat_of(&meta) != before
            {
                now.file_size = 0;
                changed.push(now);
            }
        }
        self.replace_entries(changed)
    }

    /// Runs `edit` on the transaction's index while no repository owns it, then gives the repository its index back.
    /// (`Repository::set_index` takes the old index's owner away; an index with no owner does not look objects up and
    /// does not compare racily clean entries with their files when it is written.)
    pub(crate) fn without_repository<T>(
        &mut self,
        edit: impl FnOnce(&mut Index) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.beside_repository(|_, index| edit(index))
    }

    /// [`IndexTxn::without_repository`] with the repository beside the index, to read objects from: it has an empty index
    /// meanwhile.
    fn beside_repository<T>(
        &mut self,
        edit: impl FnOnce(&Repository, &mut Index) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.capitals.get_mut().forget();
        let mut detached = self.ids.new_index()?;
        self.repo.set_index(&mut detached)?;
        let done = edit(&self.repo, &mut self.index);
        self.repo.set_index(&mut self.index)?;
        done
    }

    /// Carries out the move of `token` ([`worktree_writer::apply`]) in the working folder and in this index. No repository
    /// owns the index meanwhile: with an owner each entry that is added looks its object up again, though the writer has
    /// just read it (5,000 loose objects: 70 ms). What else an owner decides about an entry, the spellings of `.git` that
    /// `core.protectNTFS` and `core.protectHFS` name, the proof has decided for every path before a file changed; the mode
    /// and a file and a folder of one name are looked at with and without an owner.
    pub(crate) fn move_files(
        &mut self,
        token: Token,
        progress: Option<&dyn Fn(usize, usize)>,
    ) -> Result<Applied, Stopped> {
        self.moved(|repo, index| worktree_writer::apply_with_progress(token, repo, index, progress))
    }

    /// [`IndexTxn::move_files`] that puts what it creates into `made` while it runs.
    pub(crate) fn move_files_recording(&mut self, token: Token, made: &MadeList) -> Result<Applied, Stopped> {
        self.moved(|repo, index| worktree_writer::apply_recording(token, repo, index, made))
    }

    /// (`work` gets the transaction's repository, so that a writer need not open one of its own)
    fn moved(
        &mut self,
        work: impl FnOnce(&Repository, &mut Index) -> Result<Applied, Stopped>,
    ) -> Result<Applied, Stopped> {
        let mut answer = None;
        let given_back = self.beside_repository(|repo, index| {
            answer = Some(work(repo, index));
            Ok(())
        });
        let stopped = |error: &Error, done: Applied, changed| Stopped {
            notices: done.notices,
            cause: format!("the index could not be used ({})", error.message()),
            changed,
            cancelled: false,
            disk_full: false,
            unreadable: false,
            created: done.created,
            created_folders: done.created_folders,
            written: Box::default(),
        };
        match (answer, given_back) {
            (Some(Ok(done)), Err(error)) => Err(stopped(&error, done, true)),
            (Some(answer), _) => answer,
            (None, Err(error)) => Err(stopped(&error, Applied::default(), false)),
            (None, Ok(())) => unreachable!("the work ran"),
        }
    }

    /// Writes the transaction's index into its copy as the file it is, with no repository behind it. An index that
    /// belongs to a repository smudges its racily clean entries on every write by comparing each of them with its
    /// file through the diff machinery (`truncate_racily_clean`): for 6,000 files dated after the index that was
    /// 24 times what Git took, and it is the work [`IndexTxn::smudge_racy`] does already, the way Git does it. The
    /// repository is given back, as the callers go on adding by path. The bytes of the file, unless there was no memory for them.
    fn write_unscanned(&mut self) -> Result<Option<Vec<u8>>, Error> {
        let mut bytes = Vec::new();
        let is_kept = self.without_repository(|index| index.write_into(&mut bytes))?;
        if is_kept && (cfg!(debug_assertions) || super::failpoint_armed()) {
            assert!(holds_exactly(&self.guard.work, &bytes), "the bytes that are kept are not those of the file");
        }
        Ok(is_kept.then_some(bytes))
    }

    /// The bytes of the copy that was just written.
    fn bytes_of_copy(&self, kept: Option<Vec<u8>>) -> Result<Vec<u8>, Error> {
        kept.map_or_else(|| std::fs::read(&self.guard.work).map_err(|e| io_error(&e)), Ok)
    }

    /// [`IndexTxn::smudge_racy`] with the bytes of a file taken as they are, unless it was done already.
    fn smudge_racy_raw(&mut self) -> Result<(), Error> {
        self.smudge_young()?;
        let ids = self.ids;
        let mut hashed = |_: &Repository, _: &Index, _: &[u8], bytes: Vec<u8>, _: &IndexEntry| {
            ids.hash(git2::ObjectType::Blob, &bytes).ok()
        };
        self.leaving.clear();
        if !self.smudged {
            return self.smudge_racy(&|_| true, &mut hashed);
        }
        let mut passed = std::mem::take(&mut self.passed);
        passed.retain(|then| {
            let now = crate::paths::from_bytes(&then.path).and_then(|path| self.index.get_path(&path, 0));
            now.is_some_and(|now| {
                (now.id, now.mode, now.file_size, now.mtime) == (then.id, then.mode, then.file_size, then.mtime)
                    && !self.fresh.contains(&now.path)
            })
        });
        match self.repo.workdir().map(Path::to_path_buf) {
            Some(workdir) => self.compare_racy(&workdir, passed, &|_| true, &mut hashed),
            None => Ok(()),
        }
    }

    /// Writes the edited index and moves it into place, unless its bytes equal what was there (then the lock is
    /// released and `index` is untouched, as Git rolls back a lock it does not need). True when the file changed.
    pub fn commit_if_changed(mut self) -> Result<bool, Error> {
        self.write_if_changed(false)
    }

    /// [`IndexTxn::commit_if_changed`], and the repository has the index as it is in its place now, with the bytes of that
    /// file.
    pub(crate) fn commit_if_changed_in(mut self) -> Result<(bool, Option<Vec<u8>>), Error> {
        let rewritten = self.write_if_changed(true)?;
        self.end().map(|bytes| (rewritten, bytes))
    }

    /// [`IndexTxn::commit_if_changed`], and the index as it was left, for the next write of the same operation. It is what the
    /// file holds now; whoever uses it compares the file with it first ([`SeenIndex::is_still_there`]).
    pub(super) fn commit_and_keep(mut self) -> Result<(bool, Option<SeenIndex>), Error> {
        let rewritten = self.write_if_changed(true)?;
        let IndexTxn { lent, ids, index, guard, in_place, before, .. } = self;
        // (the repository lets go of the index before the lock is released)
        drop(lent);
        drop(guard);
        let kept = !matches!(in_place, InPlace::Unknown) && before.is_some();
        let kept = kept.then_some(SeenIndex { bytes: before, index, trees_proved: false });
        if cfg!(debug_assertions) || super::failpoint_armed() {
            let same = kept.as_ref().is_none_or(|kept| kept.is_what_its_bytes_say(ids));
            assert!(same, "the index that is kept is not the one in the file");
        }
        Ok((rewritten, kept))
    }

    /// [`IndexTxn::commit_if_changed`] where nobody has changed an entry, and the trees that the index remembers are those of
    /// the file: nothing is written.
    pub(crate) fn leave_unchanged(self) {
        if self.trees_proved
            && let Some(bytes) = &self.before
        {
            super::proved_trees::remember(&self.target, self.ids, bytes);
        }
    }

    /// Ends the transaction with nothing written. The repository has the index as it is in its place.
    pub(crate) fn leave(self) -> Result<(), Error> {
        self.end().map(drop)
    }

    /// Gives the repository the index as it is in its place; that file's bytes. The index in memory is taken for it only when
    /// the write left it there.
    fn end(self) -> Result<Option<Vec<u8>>, Error> {
        let IndexTxn { repo, lent, ids, target, mut index, guard, in_place, before, .. } = self;
        let known = match in_place {
            InPlace::Unknown => false,
            InPlace::Written => index.set_path(&target, true).is_ok(),
            // (the stamp first, then the content, as when the file is read)
            InPlace::Same => {
                index.set_path(&target, false).is_ok()
                    && before.as_ref().is_some_and(|bytes| holds_exactly(&target, bytes))
            }
        };
        if !known {
            index = ids.open_index(&target)?;
        }
        drop(lent);
        repo.set_index(&mut index)?;
        drop(index);
        drop(guard);
        Ok(before)
    }

    /// Writes the trees of the index as it is now and returns the whole one's id (`index_tree`).
    pub(crate) fn write_tree(&mut self) -> Result<git2::Oid, Error> {
        let id = super::index_tree::write(&self.repo, &mut self.index, self.trees_proved)?;
        self.trees_proved = true;
        Ok(id)
    }

    /// [`IndexTxn::write_tree`], which a cancel ends before the first tree is written.
    pub(super) fn write_tree_unless(&mut self, cancel: &crate::Cancel) -> anyhow::Result<git2::Oid> {
        match super::index_tree::write_unless(&self.repo, &mut self.index, self.trees_proved, cancel) {
            Ok(id) => {
                self.trees_proved = true;
                Ok(id)
            }
            Err(e) => {
                cancel.check()?;
                Err(super::fatal(&e))
            }
        }
    }

    /// [`IndexTxn::write_tree`] where the index is probably the tree `known` again, as after a stash and after its way back:
    /// the folders that hold what that tree does are remembered first, and the objects of their files are not looked for one
    /// by one. When that fails the tree is written as without it.
    pub(crate) fn write_tree_known_as(&mut self, known: git2::Oid) -> Result<git2::Oid, Error> {
        self.remember_trees_in(known);
        self.write_tree()
    }

    /// After a move to the tree of `commit`: the index remembers the trees of the folders that hold what that tree does, as
    /// after a switch by Git (test `a_switch_leaves_the_trees_in_the_index_that_git_does`), so that the next commit does not make
    /// them again. Without an answer the index is as good as before, and the commit makes them.
    pub(super) fn remember_trees_of(&mut self, commit: git2::Oid) {
        let tree = self.repo.find_commit(commit).map(|commit| commit.tree_id());
        if let Ok(tree) = tree {
            self.remember_trees_in(tree);
        }
    }

    fn remember_trees_in(&mut self, tree: git2::Oid) {
        let done = (|| {
            super::failpoint("index:remember").map_err(|e| Error::from_str(&e.to_string()))?;
            if !self.trees_proved {
                super::index_tree::forget_if_wrong(&self.repo, &mut self.index)?;
                self.trees_proved = true;
            }
            mark("old trees proved");
            super::index_tree::remember(&self.repo, &mut self.index, tree)
        })();
        mark("new trees remembered");
        // (only a shortcut failed: the write proves what is there and reports what it cannot read)
        let _: Result<(), Error> = done;
    }

    /// What tells the index file that was read under the lock. None as with [`SeenIndex::stamp`].
    pub(super) fn stamp(&self) -> Option<Stamp> {
        Stamp::of(self.ids, self.before.as_ref()?)
    }

    /// What the index and `tree` do not have alike ([`super::index_apart::apart`]).
    pub(super) fn apart_from(&mut self, tree: git2::Oid) -> Result<Vec<Apart>, Error> {
        self.prove_trees()?;
        super::index_apart::apart(&self.repo, &self.index, tree)
    }

    /// No index is written with trees that do not fit its entries, whoever put them there.
    fn prove_trees(&mut self) -> Result<(), Error> {
        if !self.trees_proved {
            super::index_tree::forget_if_wrong(&self.repo, &mut self.index)?;
            self.trees_proved = true;
        } else if cfg!(debug_assertions) || super::failpoint_armed() {
            // (whatever changes an entry takes the trees above it out of what the index remembers)
            let remembered = self.index.tree_cache()?;
            super::index_tree::forget_if_wrong(&self.repo, &mut self.index)?;
            assert!(
                self.index.tree_cache()? == remembered,
                "an edit of the index left a tree that is not right any more"
            );
        }
        Ok(())
    }

    /// `keep`: the bytes that were written are kept for [`IndexTxn::end`].
    fn write_if_changed(&mut self, keep: bool) -> Result<bool, Error> {
        if self.before.is_none() && self.index.is_empty() {
            return Ok(false);
        }
        self.smudge_racy_raw()?;
        mark("files as new as the index compared");
        self.prove_trees()?;
        mark("trees proved");
        let kept = self.write_unscanned()?;
        mark("new index written, flushed if asked, moved over the copy");
        // (without memory for the bytes the copy is read only when the caller wants them, and compared piece by piece otherwise)
        let after = if keep || kept.is_some() { Some(self.bytes_of_copy(kept)?) } else { None };
        let work = &self.guard.work;
        let same = match (&self.before, &after) {
            (Some(before), Some(after)) => before == after,
            (Some(before), None) => compare_with(work, before).map_err(|e| io_error(&e))?,
            (None, _) => false,
        };
        mark("compared with the old one");
        // (its trees were proved above, and these are the bytes that are in the index's place from here on)
        if same {
            if let Some(bytes) = &self.before {
                super::proved_trees::remember(&self.target, self.ids, bytes);
            }
            self.in_place = InPlace::Same;
            return Ok(false);
        }
        self.install()?;
        if let Some(bytes) = &after {
            super::proved_trees::remember(&self.target, self.ids, bytes);
        }
        self.before = after;
        self.in_place = InPlace::Written;
        Ok(true)
    }

    /// Writes the edited index into the copy and moves the copy over the lock and the lock over `index`. The lock is
    /// removed on failure (the index is then unchanged).
    pub fn commit(mut self) -> Result<(), Error> {
        self.smudge_racy_raw()?;
        self.prove_trees()?;
        let written = self.write_unscanned()?;
        self.install()?;
        if let Some(bytes) = written {
            super::proved_trees::remember(&self.target, self.ids, &bytes);
        }
        Ok(())
    }

    /// The written copy becomes the lock file, and that the index.
    fn install(&mut self) -> Result<(), Error> {
        let budget = Duration::from_millis(300);
        self.guard.step("index:written").map_err(|e| io_error(&e))?;
        rename_with_retry(&self.guard.work, &self.guard.lock, budget)?;
        mark("renamed to index.lock");
        self.guard.step("index:install").map_err(|e| io_error(&e))?;
        rename_with_retry(&self.guard.lock, &self.target, budget)?;
        mark("renamed to index");
        super::flush::note("the index is in its place");
        self.guard.done = true;
        Ok(())
    }
}

const INTENT_TO_ADD: u16 = 0x2000;
/// (The comparison of racily clean entries does not skip this flag; a test sets it to show that.)
#[cfg(test)]
const SKIP_WORKTREE: u16 = 0x4000;

/// Fewer racy files than this are looked at by the calling thread alone.
const LOOKED_AT_ALONE: usize = 32;

/// A bigger file is left to the calling thread: each of the others holds the content of one file in memory.
const READ_BESIDE_OTHERS: u32 = 4 * 1024 * 1024;

/// The look at the files of racy entries.
struct Looking<'a> {
    workdir: &'a Path,
    counts: Counts,
    ids: Format,
    as_it_is: AsItIs<'a>,
}

/// What a look says about an entry.
enum Look {
    /// The entry may stay as it is (true), or its file holds something else, or nobody can tell (false).
    Same(bool),
    /// The caller has to say which blob these bytes are.
    Ask(Vec<u8>),
}

impl Looking<'_> {
    fn at(&self, entry: &IndexEntry) -> Look {
        // (where no file can have the name, its content cannot be compared)
        let Some(name) = crate::paths::from_bytes(&entry.path) else { return Look::Same(true) };
        // the stat data first: where size, time or kind are no longer the entry's, the change shows anyway, so the
        // content is not read and the entry keeps its stat data. One open answers both, so they are of the same file.
        match read_racy_file(&self.workdir.join(&name), entry, self.counts) {
            RacyRead::StatDiffers | RacyRead::Gone => Look::Same(true),
            RacyRead::Unreadable => Look::Same(false),
            RacyRead::Bytes(bytes) if (self.as_it_is)(&bytes) => {
                Look::Same(self.ids.hash(git2::ObjectType::Blob, &bytes).ok() == Some(entry.id))
            }
            RacyRead::Bytes(bytes) => Look::Ask(bytes),
        }
    }

    /// For each of `entries`, whether it may stay as it is. `ask` says it of the bytes that are not stored as they are.
    ///
    /// Several threads look: the first read of a file that another program has just written waits for a virus scanner on
    /// many Windows systems (11 to 20 ms a file, for the files a `git clone` had just written), and one that waits needs no
    /// core. So there are up to sixty-four threads on Windows, and elsewhere as many as there are cores for.
    fn at_each(&self, entries: &[IndexEntry], mut ask: impl FnMut(&IndexEntry, Vec<u8>) -> bool) -> Vec<bool> {
        let mut same: Vec<Option<bool>> = vec![None; entries.len()];
        if entries.len() >= LOOKED_AT_ALONE {
            let most =
                if cfg!(windows) { 64 } else { std::thread::available_parallelism().map_or(4, |n| n.get()).min(8) };
            let threads = entries.len().div_ceil(16).min(most);
            let next = std::sync::atomic::AtomicUsize::new(0);
            // (no room: a thread keeps what it has read until it is asked for, so few contents are held at a time)
            let (answer, answers) = std::sync::mpsc::sync_channel(0);
            let look = |answer: std::sync::mpsc::SyncSender<(usize, Vec<u8>)>| {
                let mut found = Vec::new();
                loop {
                    let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(entry) = entries.get(at) else { return found };
                    if entry.file_size > READ_BESIDE_OTHERS {
                        continue;
                    }
                    match self.at(entry) {
                        Look::Same(same) => found.push((at, same)),
                        Look::Ask(bytes) => {
                            if answer.send((at, bytes)).is_err() {
                                return found;
                            }
                        }
                    }
                }
            };
            std::thread::scope(|scope| {
                let look = &look;
                let started: Vec<_> = (0..threads)
                    .map_while(|_| {
                        let answer = answer.clone();
                        std::thread::Builder::new().spawn_scoped(scope, move || look(answer)).ok()
                    })
                    .collect();
                drop(answer);
                for (at, bytes) in answers {
                    same[at] = Some(ask(&entries[at], bytes));
                }
                for (at, answer) in started.into_iter().filter_map(|thread| thread.join().ok()).flatten() {
                    same[at] = Some(answer);
                }
            });
        }
        // (the big files, and whatever no thread has answered)
        let rest = entries.iter().zip(same).map(|(entry, same)| {
            same.unwrap_or_else(|| match self.at(entry) {
                Look::Same(same) => same,
                Look::Ask(bytes) => ask(entry, bytes),
            })
        });
        rest.collect()
    }
}

/// What one look at a racy entry's file found.
enum RacyRead {
    /// The kind, the size, the modification second or the creation second are no longer the entry's. The change shows
    /// without a mark, so the entry stays as it is.
    StatDiffers,
    /// There is no file: the entry stays as it is.
    Gone,
    /// The content as an index entry would hold it: the bytes of a regular file, the target of a link (or, where links
    /// are files, the file).
    Bytes(Vec<u8>),
    /// The stat data match but the content cannot be looked at (another program holds the file, it is neither a file
    /// nor a link, or it is too big): the entry is smudged, so that it does not pass for clean.
    Unreadable,
}

/// A file bigger than this is not read to compare it: its entry is smudged.
const COMPARE_LIMIT: u64 = 256 * 1024 * 1024;

/// Which of a file's stat data count (`core.trustctime` with `core.checkstat`, `core.filemode`).
#[derive(Clone, Copy)]
struct Counts {
    change_time: bool,
    executable: bool,
}

/// Whether `meta` is no longer what `entry` records: the kind, the size, the executable bit, and the whole seconds of
/// the modification and of the creation (change) time, each where it counts. The inode and the owner are not asked,
/// which only means that fewer entries are left alone.
fn stat_differs(meta: &std::fs::Metadata, entry: &IndexEntry, counts: Counts) -> bool {
    let link_entry = entry.mode & 0o170000 == 0o120000;
    let kind_differs = if link_entry { !(meta.file_type().is_symlink() || meta.is_file()) } else { !meta.is_file() };
    if kind_differs || entry.file_size != super::size_in_the_index(meta.len()) {
        return true;
    }
    if counts.executable && !link_entry && (entry.mode & 0o100 != 0) != file_is_executable(meta) {
        return true;
    }
    let seconds = |time: Option<std::time::SystemTime>| {
        time.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64)
    };
    if let Some(modified) = seconds(meta.modified().ok())
        && i64::from(entry.mtime.seconds()) != modified
    {
        return true;
    }
    counts.change_time && matches!(change_seconds(meta), Some(changed) if i64::from(entry.ctime.seconds()) != changed)
}

/// The "ctime" Git records: the creation time on Windows, the inode change time elsewhere.
#[cfg(not(unix))]
fn change_seconds(meta: &std::fs::Metadata) -> Option<i64> {
    meta.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64)
}

#[cfg(unix)]
fn change_seconds(meta: &std::fs::Metadata) -> Option<i64> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.ctime())
}

/// Opens the file at `path` once, as itself (a link is not followed), and answers from that handle: the stat fields
/// first, then, when they match, the content. A file that cannot be opened (held by another program, which only
/// `lstat` can look at) is compared by its stat data alone, as Git does.
fn read_racy_file(path: &Path, entry: &IndexEntry, counts: Counts) -> RacyRead {
    let link_entry = entry.mode & 0o170000 == 0o120000;
    let Some((file, meta)) = open_itself(path) else {
        // a folder cannot be opened as a file, a held file cannot be opened at all: the stat data tell
        return match std::fs::symlink_metadata(path) {
            Ok(meta) if stat_differs(&meta, entry, counts) => RacyRead::StatDiffers,
            Ok(_) => RacyRead::Unreadable,
            Err(_) => RacyRead::Gone,
        };
    };
    if stat_differs(&meta, entry, counts) {
        return RacyRead::StatDiffers;
    }
    if link_entry && meta.file_type().is_symlink() {
        return match std::fs::read_link(path) {
            Ok(target) => RacyRead::Bytes(target.to_string_lossy().into_owned().into_bytes()),
            Err(_) => RacyRead::Unreadable,
        };
    }
    let Some(mut file) = file else { return RacyRead::Unreadable };
    if !meta.is_file() || meta.len() > COMPARE_LIMIT {
        return RacyRead::Unreadable;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    match std::io::Read::read_to_end(&mut file, &mut bytes) {
        Ok(_) => RacyRead::Bytes(bytes),
        Err(_) => RacyRead::Unreadable,
    }
}

/// The file at `path` opened for reading without following a link, with its metadata (read from the handle on
/// Windows, where this is the only look at the file).
#[cfg(windows)]
fn open_itself(path: &Path) -> Option<(Option<std::fs::File>, std::fs::Metadata)> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_FLAG_OPEN_REPARSE_POINT: a link is opened itself, as `symlink_metadata` looks at it
    let file = std::fs::OpenOptions::new().read(true).custom_flags(0x0020_0000).open(path).ok()?;
    let meta = file.metadata().ok()?;
    Some((Some(file), meta))
}

/// Everywhere else the type check is an `lstat` (no content is touched), and only a regular file is opened: opening a
/// named pipe would wait for a writer, with `index.lock` held.
#[cfg(not(windows))]
fn open_itself(path: &Path) -> Option<(Option<std::fs::File>, std::fs::Metadata)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() {
        // nothing to read from a handle: the caller reads the link
        return Some((None, meta));
    }
    if !meta.is_file() {
        // a folder, a pipe, a device: the caller compares the kind and, if it is not a difference, smudges
        return Some((None, meta));
    }
    Some((Some(crate::plain_file::open(path).ok()?), meta))
}

fn io_anyhow(error: &std::io::Error) -> anyhow::Error {
    crate::errors::git_error(format!("fatal: {error}"), 128)
}

/// `rename` retried for `budget` when Windows reports a sharing violation (somebody has the file open without delete
/// sharing; typically an editor, a terminal's `git status` or an antivirus scan).
pub fn rename_with_retry(from: &Path, to: &Path, budget: Duration) -> Result<(), Error> {
    let started = Instant::now();
    let mut refused = 0;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => {
                marks::tried_again("rename", refused);
                return Ok(());
            }
            Err(e) if sharing_violation(&e) && started.elapsed() < budget => {
                refused += 1;
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => return Err(io_error(&e)),
        }
    }
}

#[cfg(windows)]
pub(super) fn sharing_violation(error: &std::io::Error) -> bool {
    // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
    error.kind() == std::io::ErrorKind::PermissionDenied || matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

#[cfg(not(windows))]
pub(super) fn sharing_violation(_: &std::io::Error) -> bool {
    false
}

pub(super) fn file_is_executable(stat: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        stat.permissions().mode() & 0o100 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = stat;
        false
    }
}

/// Why the file at `path` was not taken into the index, when it is because of the object `id`, which was there for its content.
fn not_usable(path: &str, id: git2::Oid, error: Error) -> Error {
    if error.class() == git2::ErrorClass::Index || error.code() == git2::ErrorCode::NotFound {
        return error; // (it is about the name, which is in it, or the object is gone again)
    }
    let text = format!(
        "the repository has an object for the content of '{path}' that can't be used ({id}): {}",
        error.message()
    );
    Error::new(error.code(), error.class(), text)
}

/// An index entry with the stat fields libgit2 itself would take from `stat` (the id, mode and path are the caller's).
pub(crate) fn stat_entry(stat: &std::fs::Metadata, id: Oid) -> IndexEntry {
    let time = |t: std::io::Result<std::time::SystemTime>| {
        t.ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(IndexTime::new(0, 0), |d| IndexTime::new(d.as_secs() as i32, d.subsec_nanos()))
    };
    #[cfg(not(unix))]
    let (dev, ino, uid, gid) = (0u32, 0u32, 0u32, 0u32);
    #[cfg(unix)]
    let (dev, ino, uid, gid) = {
        use std::os::unix::fs::MetadataExt;
        (stat.dev() as u32, stat.ino() as u32, stat.uid(), stat.gid())
    };
    #[cfg(unix)]
    let (ctime, mtime) = {
        use std::os::unix::fs::MetadataExt;
        (
            IndexTime::new(stat.ctime() as i32, stat.ctime_nsec() as u32),
            IndexTime::new(stat.mtime() as i32, stat.mtime_nsec() as u32),
        )
    };
    #[cfg(not(unix))]
    let (ctime, mtime) = (time(stat.created()), time(stat.modified()));
    #[cfg(unix)]
    let _ = time;
    IndexEntry {
        ctime,
        mtime,
        dev,
        ino,
        mode: 0,
        uid,
        gid,
        file_size: super::size_in_the_index(stat.len()),
        id,
        flags: 0,
        flags_extended: 0,
        path: Vec::new(),
    }
}

#[cfg(test)]
mod phantom {
    use std::cell::RefCell;
    use std::path::Path;

    thread_local! {
        static NAME: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    pub fn applies(path: &Path) -> bool {
        NAME.with(|name| {
            name.borrow().as_ref().is_some_and(|name| path.components().any(|c| c.as_os_str() == name.as_str()))
        })
    }

    pub fn set(name: Option<&str>) {
        NAME.with(|slot| *slot.borrow_mut() = name.map(str::to_string));
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    fn link_folder(link: &Path, target: &Path) -> bool {
        #[cfg(windows)]
        {
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .stdout(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
    }

    fn unlink_folder(link: &Path) {
        #[cfg(windows)]
        let _ = std::fs::remove_dir(link);
        #[cfg(unix)]
        let _ = std::fs::remove_file(link);
    }

    /// A repository at `top/real` and a link `top/jn` to it. None where the machine cannot make the link.
    fn linked(name: &str) -> Option<(PathBuf, PathBuf)> {
        let top = std::env::temp_dir().join(format!("simplegit-core-tests-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(&top).unwrap();
        let real = top.join("real");
        Repository::init(&real).unwrap();
        let link = top.join("jn");
        link_folder(&link, &real).then_some((top, link))
    }

    /// The folder every write opens is the one a link leads to, in the plain form (no `\\?\`), whether the link is the folder
    /// or a folder above it; a folder that is not there is given back as it was.
    #[test]
    fn resolved_folder_leads_through_a_link_in_the_plain_form() {
        let Some((top, link)) = linked("resolved-link") else { return };
        let real = std::fs::canonicalize(top.join("real")).unwrap();
        for folder in [link.clone(), link.join(".git")] {
            let resolved = super::super::resolved_folder(&folder);
            assert!(!resolved.components().any(|c| c.as_os_str() == "jn"), "{}", resolved.display());
            assert!(!resolved.to_string_lossy().starts_with(r"\\?\"), "{}", resolved.display());
            assert!(std::fs::canonicalize(&resolved).unwrap().starts_with(&real), "{}", resolved.display());
        }
        let missing = link.join("not-there");
        assert_eq!(super::super::resolved_folder(&missing), missing);
        unlink_folder(&link);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// The checkout is opened by the folder the link leads to: libgit2 and every file made in the repository's folder
    /// see no link.
    #[test]
    fn begin_opens_the_checkout_by_the_folder_a_link_leads_to() {
        let Some((top, link)) = linked("begin-link") else { return };
        let txn = IndexTxn::begin(&link, "test").expect("begin through the link");
        let repo_path = txn.repo.path().to_path_buf();
        assert!(!repo_path.components().any(|c| c.as_os_str() == "jn"), "{}", repo_path.display());
        assert!(!txn.lock_path().components().any(|c| c.as_os_str() == "jn"), "{}", txn.lock_path().display());
        assert!(top.join("real").join(".git").join("index.lock").exists());
        drop(txn);
        assert!(!top.join("real").join(".git").join("index.lock").exists());
        unlink_folder(&link);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// `open_for_write` opens the checkout by the folder a link leads to too: the handle's working folder, and so every
    /// file a write makes through it, has no link in its path.
    #[test]
    fn open_resolved_opens_the_checkout_by_the_folder_a_link_leads_to() {
        let Some((top, link)) = linked("open-resolved") else { return };
        let repo = super::super::open_resolved(&link).expect("open through the link");
        let git_directory = repo.path().to_path_buf();
        assert!(!git_directory.components().any(|c| c.as_os_str() == "jn"), "{}", git_directory.display());
        let workdir = repo.workdir().map(Path::to_path_buf).unwrap_or_default();
        assert!(!workdir.components().any(|c| c.as_os_str() == "jn"), "{}", workdir.display());
        drop(repo);
        unlink_folder(&link);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// A system that says "exists" for a new file behind a link: the lock is taken all the same, and a lock that is
    /// really held is still reported as held.
    #[test]
    fn a_phantom_exists_behind_a_link_is_not_a_held_lock() {
        let Some((top, link)) = linked("phantom") else { return };
        phantom::set(Some("jn"));
        let txn = IndexTxn::begin(&link, "test");
        phantom::set(None);
        let txn = txn.expect("the phantom answer was believed");
        assert!(top.join("real").join(".git").join("index.lock").exists());
        drop(txn);
        std::fs::write(top.join("real").join(".git").join("index.lock"), "x").unwrap();
        let error = IndexTxn::begin(&link, "test").err().expect("held");
        assert!(super::super::lock_held(&error).is_some(), "{error}");
        assert!(top.join("real").join(".git").join("index.lock").exists(), "a held lock is never removed");
        unlink_folder(&link);
        let _ = std::fs::remove_dir_all(&top);
    }
}

#[cfg(test)]
mod smudge_tests {
    use super::*;
    use std::time::SystemTime;

    /// A repository whose index (written by libgit2) holds `names`, every file's time an hour ahead (on a slow computer the
    /// index can take many seconds): all entries are racy. Returns the folder and that time. The change time does not count here:
    /// on a busy computer a test's edit may fall into the next second, and the entry would not be racy any more.
    fn racy_repository(name: &str, files: &[(&str, &str)]) -> (PathBuf, SystemTime) {
        let top = std::env::temp_dir().join(format!("simplegit-core-tests-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(&top).unwrap();
        let repo = Repository::init(&top).unwrap();
        repo.config().unwrap().set_bool("core.trustctime", false).unwrap();
        // (Git for Windows sets it for the whole computer, and the entries here are for the bytes as they are)
        repo.config().unwrap().set_bool("core.autocrlf", false).unwrap();
        let ahead = SystemTime::now() + Duration::from_secs(3600);
        let mut index = repo.index().unwrap();
        for (file, text) in files {
            std::fs::create_dir_all(top.join(file).parent().unwrap()).unwrap();
            std::fs::write(top.join(file), text).unwrap();
            std::fs::File::options().write(true).open(top.join(file)).unwrap().set_modified(ahead).unwrap();
            index.add_path(Path::new(file)).unwrap();
        }
        index.write().unwrap();
        (top, ahead)
    }

    fn set_time(path: &Path, time: SystemTime) {
        std::fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
    }

    fn size_of(txn: &IndexTxn, name: &str) -> u32 {
        txn.index.get_path(Path::new(name), 0).unwrap().file_size
    }

    /// Reads counted: the closure is what `smudge_racy` asks for each entry it has to read.
    fn smudge(txn: &mut IndexTxn) -> usize {
        let mut asked = 0usize;
        txn.smudge_racy(&|_| false, &mut |_, _, _, bytes, _| {
            asked += 1;
            git2::Oid::hash_object(git2::ObjectType::Blob, &bytes).ok()
        })
        .unwrap();
        asked
    }

    /// Two indexes of one size whose checksums are zero (`index.skipHash`), one put in the place of the other between the
    /// first look and the lock, with its times: the transaction works on the one that is there under the lock. One that
    /// cannot be read there is refused, and leaves no lock.
    #[test]
    fn an_index_that_was_replaced_before_the_lock_is_read_again() {
        let (top, _) = racy_repository("replaced-index", &[("a.txt", "aaaa")]);
        let path = top.join(".git").join("index");
        let sum_at = |bytes: &[u8]| bytes.len() - 20;
        let mut first = std::fs::read(&path).unwrap();
        let at = sum_at(&first);
        first[at..].fill(0);
        let id = git2::Oid::hash_object(git2::ObjectType::Blob, b"aaaa").unwrap();
        let place = first.windows(20).position(|window| window == id.as_bytes()).unwrap();
        let other = git2::Oid::hash_object(git2::ObjectType::Blob, b"bbbb").unwrap();
        let mut second = first.clone();
        second[place..place + 20].copy_from_slice(other.as_bytes());
        let mut broken = first.clone();
        broken[..4].copy_from_slice(b"XXXX");
        let mut shorter = first.clone();
        shorter.truncate(at - 8);
        let cases = [(&first, true), (&second, true), (&broken, false), (&shorter, false)];
        // (also with a reading that is older: the one a proof was made with)
        for ((then, readable), seen_before) in cases.into_iter().flat_map(|case| [(case, false), (case, true)]) {
            std::fs::write(&path, &first).unwrap();
            let seen = seen_before.then(|| SeenIndex::read(&Repository::open(&top).unwrap(), "test").unwrap());
            let time = std::fs::metadata(&path).unwrap().modified().unwrap();
            let (at, then) = (path.clone(), then.clone());
            let now = then.clone();
            set_before_lock_hook(Some(Box::new(move || {
                std::fs::write(&at, &now).unwrap();
                set_time(&at, time);
            })));
            let txn = IndexTxn::begin_in(&Rc::new(Repository::open(&top).unwrap()), "test", seen);
            set_before_lock_hook(None);
            assert_eq!(txn.is_ok(), readable);
            if let Ok(txn) = txn {
                let expected = if then == second { other } else { id };
                assert_eq!(txn.index.get_path(Path::new("a.txt"), 0).unwrap().id, expected);
                assert_eq!(txn.before.as_deref(), Some(then.as_slice()));
            }
            assert!(!top.join(".git").join("index.lock").exists());
            assert_eq!(std::fs::read(&path).unwrap(), then, "the index is as it was");
        }
        // no index at the look, one under the lock; and the other way round
        std::fs::remove_file(&path).unwrap();
        let none = SeenIndex::read(&Repository::open(&top).unwrap(), "test").unwrap();
        assert!(none.index().is_empty());
        std::fs::write(&path, &second).unwrap();
        let txn = IndexTxn::begin_in(&Rc::new(Repository::open(&top).unwrap()), "test", Some(none)).unwrap();
        assert_eq!(txn.index.get_path(Path::new("a.txt"), 0).unwrap().id, other);
        drop(txn);
        let seen = SeenIndex::read(&Repository::open(&top).unwrap(), "test").unwrap();
        std::fs::remove_file(&path).unwrap();
        let txn = IndexTxn::begin_in(&Rc::new(Repository::open(&top).unwrap()), "test", Some(seen)).unwrap();
        assert!(txn.index.is_empty() && txn.before.is_none());
        drop(txn);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// An index parsed from its bytes is the one libgit2 reads from the file, and one that is cut off anywhere, too long or
    /// changed is refused with the same words: versions 2 to 4, both kinds of ids, with extensions, the checksum right or not.
    #[test]
    fn an_index_from_its_bytes_is_the_index_of_the_file() {
        let top = std::env::temp_dir().join(format!("simplegit-core-tests-index-bytes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(&top).unwrap();
        let (mut refused, mut read) = (0, 0);
        for ids in [Format::Sha1, Format::Sha256] {
            let repo = Repository::init(top.join(format!("{ids:?}"))).unwrap();
            repo.set_empty_object_format(ids.to_git2()).unwrap();
            let blob = repo.blob(b"text").unwrap();
            for version in [2, 3, 4] {
                let file = top.join("index");
                let _ = std::fs::remove_file(&file);
                let mut index = ids.open_index(&file).unwrap();
                index.set_version(version).unwrap();
                for (path, stage) in [("a.txt", 0u16), ("folder/one", 0), ("folder/two", 0), ("last", 0)] {
                    let flags_extended = if version > 2 && path == "last" { 1 << 13 } else { 0 };
                    let path = path.as_bytes().to_vec();
                    let entry = IndexEntry { path, flags: stage << 12, flags_extended, ..empty_entry(blob) };
                    index.add(&entry).unwrap();
                }
                index.write_tree_to(&repo).unwrap();
                index.write().unwrap();
                drop(index);
                let whole = std::fs::read(&file).unwrap();
                assert_eq!(whole[7], version as u8);
                let sum = whole.len() - ids.raw_len();
                let mut made: Vec<(String, Vec<u8>)> = vec![("whole".into(), whole.clone())];
                // (a file shorter than a checksum: see the test below)
                for len in ids.raw_len()..whole.len() {
                    made.push((format!("cut to {len}"), whole[..len].to_vec()));
                }
                let mut damaged = |what: String, mut bytes: Vec<u8>| {
                    let digest = ids.file_digest(&bytes);
                    bytes.extend_from_slice(&digest);
                    made.push((what, bytes));
                };
                for len in 0..sum {
                    damaged(format!("cut to {len}, with its checksum"), whole[..len].to_vec());
                    let mut bytes = whole[..sum].to_vec();
                    bytes[len] ^= 0xff;
                    damaged(format!("byte {len} changed, with its checksum"), bytes);
                }
                for more in [1, 8, 40] {
                    damaged(format!("{more} zeros more"), [&whole[..sum], &vec![0; more]].concat());
                }
                damaged("an extension more".into(), [&whole[..sum], b"ZZZZ\0\0\0\x02ab"].concat());
                damaged("an extension that must be known".into(), [&whole[..sum], b"zzzz\0\0\0\x02ab"].concat());
                let mut long = whole.clone();
                long.extend_from_slice(&[7; 64]);
                made.push(("longer than its checksum says".into(), long));
                for (what, bytes) in made {
                    let what = format!("{ids:?}, version {version}, {what}");
                    std::fs::write(&file, &bytes).unwrap();
                    let from_file = ids.open_index(&file);
                    let mut index = ids.new_index().unwrap();
                    let mut same = bytes.clone();
                    let from_bytes = index.read_from(&mut same);
                    assert_eq!(same, bytes, "{what}");
                    match (from_file, from_bytes) {
                        (Ok(file), Ok(())) => {
                            read += 1;
                            let entries = |index: &Index| -> Vec<String> {
                                index.iter().map(|entry| format!("{:?} {:?}", entry.path, show(&entry))).collect()
                            };
                            assert_eq!(entries(&file), entries(&index), "{what}");
                            assert_eq!(file.version(), index.version(), "{what}");
                            assert_eq!(
                                format!("{:?}", file.tree_cache().ok()),
                                format!("{:?}", index.tree_cache().ok()),
                                "{what}"
                            );
                        }
                        (Err(file), Err(bytes)) => {
                            refused += 1;
                            assert_eq!(
                                (file.message(), file.class(), file.code()),
                                (bytes.message(), bytes.class(), bytes.code()),
                                "{what}"
                            );
                        }
                        (file, bytes) => panic!("{what}: {:?} and {bytes:?}", file.map(|_| ())),
                    }
                }
            }
        }
        assert!(refused > 1000 && read > 1000, "{refused} refused, {read} read");
        let _ = std::fs::remove_dir_all(&top);
    }

    /// The refusal comes before the lock and says what helps, wherever the file ends.
    #[test]
    fn an_index_that_is_cut_off_is_refused_before_the_lock() {
        let (top, _) = racy_repository("index-cut", &[("a.txt", "aaaa")]);
        let path = top.join(".git").join("index");
        let whole = std::fs::read(&path).unwrap();
        for len in 0..whole.len() {
            std::fs::write(&path, &whole[..len]).unwrap();
            let refused = IndexTxn::begin(&top, "test").err().unwrap().to_string();
            assert!(refused.contains("is damaged") && refused.contains("`git reset`"), "cut to {len}: {refused}");
            assert!(!top.join(".git").join("index.lock").exists());
            assert_eq!(std::fs::read(&path).unwrap(), whole[..len]);
        }
        let _ = std::fs::remove_dir_all(&top);
    }

    fn empty_entry(id: git2::Oid) -> IndexEntry {
        IndexEntry {
            ctime: IndexTime::new(1, 2),
            mtime: IndexTime::new(3, 4),
            dev: 5,
            ino: 6,
            mode: MODE_FILE,
            uid: 7,
            gid: 8,
            file_size: 4,
            id,
            flags: 0,
            flags_extended: 0,
            path: Vec::new(),
        }
    }

    fn show(entry: &IndexEntry) -> impl std::fmt::Debug + use<> {
        let times = [entry.ctime, entry.mtime].map(|time| (time.seconds(), time.nanoseconds()));
        let numbers = [entry.dev, entry.ino, entry.mode, entry.uid, entry.gid, entry.file_size];
        (times, numbers, entry.id, entry.flags, entry.flags_extended)
    }

    /// The handle a transaction gives back has the index in memory without reading its file again. Another program that
    /// writes the index after that, or in the moment before, is noticed at the next look: also with the same length and the
    /// same time.
    #[test]
    fn an_index_another_program_writes_after_ours_is_noticed() {
        let first = git2::Oid::hash_object(git2::ObjectType::Blob, b"aaaa").unwrap();
        let third = git2::Oid::hash_object(git2::ObjectType::Blob, b"cccc").unwrap();
        for changed in [true, false] {
            for before_the_end in [true, false] {
                for renamed in [true, false] {
                    let what = format!("changed {changed}, before the end {before_the_end}, renamed {renamed}");
                    let (top, _) = racy_repository("index-after", &[("a.txt", "aaaa"), ("b.txt", "bbbb")]);
                    let path = top.join(".git").join("index");
                    let mut txn = IndexTxn::begin(&top, "test").unwrap();
                    if changed {
                        txn.index.remove_path(Path::new("b.txt")).unwrap();
                    }
                    // (the racy entries are marked by a first write, so that the second changes nothing)
                    let mut txn = if changed {
                        txn
                    } else {
                        txn.write_if_changed(true).unwrap();
                        drop(txn);
                        IndexTxn::begin(&top, "test").unwrap()
                    };
                    assert_eq!(txn.write_if_changed(true).unwrap(), changed, "{what}");
                    let ours = std::fs::read(&path).unwrap();
                    let time = std::fs::metadata(&path).unwrap().modified().unwrap();
                    let mut theirs = ours.clone();
                    let place = theirs.windows(20).position(|window| window == first.as_bytes()).unwrap();
                    theirs[place..place + 20].copy_from_slice(third.as_bytes());
                    let end = theirs.len() - 20;
                    let digest = Format::Sha1.file_digest(&theirs[..end]);
                    theirs[end..].copy_from_slice(&digest);
                    let put = || {
                        let new = if renamed { path.with_extension("new") } else { path.clone() };
                        std::fs::write(&new, &theirs).unwrap();
                        set_time(&new, time);
                        if renamed {
                            std::fs::rename(&new, &path).unwrap();
                        }
                    };
                    if before_the_end {
                        put();
                    }
                    let repo = Rc::clone(&txn.repo);
                    txn.end().unwrap();
                    let mut index = repo.index().unwrap();
                    let id = |index: &Index| index.get_path(Path::new("a.txt"), 0).unwrap().id;
                    if !before_the_end {
                        index.read(false).unwrap();
                        assert_eq!(id(&index), first, "{what}");
                        put();
                    } else if !changed {
                        // (nothing was written: what the handle holds is what is in the index's place)
                        assert_eq!(id(&index), third, "{what}");
                    }
                    index.read(false).unwrap();
                    assert_eq!(id(&index), third, "{what}");
                    drop((index, repo));
                    let _ = std::fs::remove_dir_all(&top);
                }
            }
        }
    }

    /// The trees in the index of our last write are not proved a second time, and those in any other index are.
    #[test]
    fn only_the_index_that_was_left_has_its_trees_proved() {
        let (top, _) = racy_repository("trees-proved", &[("a.txt", "aaaa"), ("dir/b.txt", "bbbb")]);
        let path = top.join(".git").join("index");
        let proved = || IndexTxn::begin(&top, "test").unwrap().trees_proved;
        assert!(!proved(), "nobody has looked at this index");
        let mut txn = IndexTxn::begin(&top, "test").unwrap();
        txn.write_tree().unwrap();
        assert!(txn.commit_if_changed().unwrap());
        assert!(proved());
        // (a write that changes nothing leaves the index that was proved)
        assert!(!IndexTxn::begin(&top, "test").unwrap().commit_if_changed().unwrap());
        assert!(proved());
        let ours = std::fs::read(&path).unwrap();
        let mut theirs = ours.clone();
        let (end, tree) = (ours.len() - 20, ours.windows(4).rposition(|name| name == b"TREE").unwrap());
        // (the last byte of the extension is one of an id)
        assert!(tree + 8 < end);
        theirs[end - 1] ^= 1;
        let sum = Format::Sha1.file_digest(&theirs[..end]);
        theirs[end..].copy_from_slice(&sum);
        std::fs::write(&path, &theirs).unwrap();
        assert!(!proved(), "an index with another tree");
        // (the end of our file under another content: the index is refused)
        theirs[end..].copy_from_slice(&ours[end..]);
        std::fs::write(&path, &theirs).unwrap();
        assert!(IndexTxn::begin(&top, "test").is_err());
        std::fs::write(&path, &ours).unwrap();
        assert!(proved());
        let _ = std::fs::remove_dir_all(&top);
    }

    /// A racy entry whose file has another size is left as it is, and nothing is read for it: the size shows the
    /// change.
    #[test]
    fn a_racy_entry_whose_size_changed_is_not_read() {
        let (top, ahead) = racy_repository("smudge-size", &[("a.txt", "aaaa"), ("b.txt", "bbbb")]);
        std::fs::write(top.join("a.txt"), "aaaaaa").unwrap();
        set_time(&top.join("a.txt"), ahead);
        let mut txn = IndexTxn::begin(&top, "test").unwrap();
        assert_eq!(smudge(&mut txn), 1, "only b.txt (same size and time) is read");
        assert_eq!(size_of(&txn, "a.txt"), 4, "an entry that already differs keeps its stat data");
        assert_eq!(size_of(&txn, "b.txt"), 4);
        drop(txn);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// The same size and time but other content is still found by reading, and smudged.
    #[test]
    fn a_racy_entry_with_the_same_stat_and_other_content_is_smudged() {
        let (top, ahead) = racy_repository("smudge-same", &[("a.txt", "aaaa")]);
        std::fs::write(top.join("a.txt"), "bbbb").unwrap();
        set_time(&top.join("a.txt"), ahead);
        let mut txn = IndexTxn::begin(&top, "test").unwrap();
        assert_eq!(smudge(&mut txn), 1);
        assert_eq!(size_of(&txn, "a.txt"), 0);
        drop(txn);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// Files that several threads look at, most of them unchanged: each one that holds something else is marked, whoever has
    /// to say what its bytes are, and no other. A file too big for the threads is among both.
    #[test]
    fn many_racy_entries_are_all_compared() {
        let big = "b".repeat(READ_BESIDE_OTHERS as usize + 1);
        let names: Vec<String> = (0..200).map(|number| format!("f{number:03}.txt")).collect();
        let text = |number: usize| match number {
            20 | 21 => big.clone(),
            _ if number.is_multiple_of(3) => format!("{number:03}\r\n"),
            _ => format!("{number:03}\n"),
        };
        let texts: Vec<String> = (0..names.len()).map(text).collect();
        let files: Vec<(&str, &str)> = names.iter().zip(&texts).map(|(name, text)| (&**name, &**text)).collect();
        let (top, ahead) = racy_repository("smudge-many", &files);
        let is_edited = |number: usize| number.is_multiple_of(7);
        for number in (0..names.len()).filter(|number| is_edited(*number)) {
            std::fs::write(top.join(&names[number]), texts[number].replacen(['0', '1', 'b'], "x", 1)).unwrap();
            set_time(&top.join(&names[number]), ahead);
        }
        for asks in [true, false] {
            let mut txn = IndexTxn::begin(&top, "test").unwrap();
            let mut asked = std::collections::BTreeSet::new();
            let as_it_is = |bytes: &[u8]| !(asks && bytes.contains(&b'\r'));
            txn.smudge_racy(&as_it_is, &mut |_, _, path, bytes, _| {
                assert!(asked.insert(path.to_vec()), "asked twice");
                git2::Oid::hash_object(git2::ObjectType::Blob, &bytes).ok()
            })
            .unwrap();
            assert_eq!(asked.len(), if asks { texts.iter().filter(|text| text.contains('\r')).count() } else { 0 });
            for (number, name) in names.iter().enumerate() {
                let expected = if is_edited(number) { 0 } else { texts[number].len() as u32 };
                assert_eq!(size_of(&txn, name), expected, "{name}, asks {asks}");
            }
        }
        let _ = std::fs::remove_dir_all(&top);
    }

    /// An entry the move is to replace is not read. One that is there unchanged when the index is written is read then: an
    /// edit behind it must not pass for clean.
    #[test]
    fn a_racy_entry_that_was_to_be_replaced_and_was_not_is_compared_at_the_write() {
        let files = [("a.txt", "aaaa"), ("b.txt", "bbbb"), ("c.txt", "cccc"), ("d.txt", "dddd")];
        let (top, ahead) = racy_repository("smudge-leaving", &files);
        for name in ["a.txt", "c.txt"] {
            std::fs::write(top.join(name), "eeee").unwrap();
            set_time(&top.join(name), ahead);
        }
        let mut txn = IndexTxn::begin(&top, "test").unwrap();
        txn.leaving(&["a.txt", "b.txt", "c.txt"]);
        assert_eq!(smudge(&mut txn), 1, "only d.txt is read");
        assert_eq!(size_of(&txn, "a.txt"), 4);
        // the move gives c.txt its new entry, and a.txt and b.txt stay
        let mut entry = txn.index.get_path(Path::new("c.txt"), 0).unwrap();
        entry.id = txn.repo.blob(b"eeee").unwrap();
        txn.replace_entries(vec![entry]).unwrap();
        assert!(txn.commit_if_changed().unwrap());
        let index = Repository::open(&top).unwrap().index().unwrap();
        let sizes = ["a.txt", "b.txt", "c.txt", "d.txt"].map(|n| index.get_path(Path::new(n), 0).unwrap().file_size);
        assert_eq!(sizes, [0, 4, 4, 4]);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// A racy entry whose file was deleted is left as it is: a missing file shows as deleted without any mark.
    #[test]
    fn a_racy_entry_whose_file_is_gone_is_not_smudged() {
        let (top, _) = racy_repository("smudge-gone", &[("a.txt", "aaaa"), ("b.txt", "bbbb")]);
        std::fs::remove_file(top.join("a.txt")).unwrap();
        let mut txn = IndexTxn::begin(&top, "test").unwrap();
        smudge(&mut txn);
        assert_eq!(size_of(&txn, "a.txt"), 4, "a deleted file's entry keeps its stat data");
        assert_eq!(size_of(&txn, "b.txt"), 4);
        drop(txn);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// A racy skip-worktree entry whose file was edited in the same second is smudged like any other, so that the edit
    /// still shows once the bit is cleared.
    #[test]
    fn a_racy_skip_worktree_entry_is_smudged() {
        let (top, ahead) = racy_repository("smudge-skip", &[("a.txt", "aaaa")]);
        std::fs::write(top.join("a.txt"), "bbbb").unwrap();
        set_time(&top.join("a.txt"), ahead);
        let mut txn = IndexTxn::begin(&top, "test").unwrap();
        let mut entry = txn.index.get_path(Path::new("a.txt"), 0).unwrap();
        entry.flags |= 0x4000;
        entry.flags_extended |= SKIP_WORKTREE;
        txn.index.add(&entry).unwrap();
        assert_eq!(smudge(&mut txn), 1);
        assert_eq!(size_of(&txn, "a.txt"), 0);
        drop(txn);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// The settings are asked for once, when the index is locked, however many files are compared; what is written to them
    /// afterwards counts for the next operation.
    #[test]
    fn the_settings_of_an_index_update_are_read_once_and_not_for_each_file() {
        let names: Vec<String> = (0..12).map(|n| format!("{n}.txt")).collect();
        let files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "aaaa")).collect();
        let (top, ahead) = racy_repository("settings-once", &files);
        let taken = || crate::config_value::STATES_TAKEN.with(std::cell::Cell::get);
        let before = taken();
        let mut txn = IndexTxn::begin(&top, "test").unwrap();
        assert!(!txn.settings.trust_ctime && txn.settings.check_stat);
        let config = Repository::open(&top).unwrap().config().unwrap();
        config.open_level(git2::ConfigLevel::Local).unwrap().set_bool("core.trustctime", true).unwrap();
        for name in &names {
            std::fs::write(top.join(name), "bbbb").unwrap();
            set_time(&top.join(name), ahead);
            // (another change time: with the setting as it is by now the file would not be read)
            let entry = txn.index.get_path(Path::new(name), 0).unwrap();
            txn.index.add(&IndexEntry { ctime: git2::IndexTime::new(1_000_000, 0), ..entry }).unwrap();
            let entry = txn.index.get_path(Path::new(name), 0).unwrap();
            let meta = std::fs::symlink_metadata(top.join(name)).unwrap();
            assert!(!super::super::refresh::is_settled(&txn, &entry, &meta), "{name}");
        }
        assert_eq!(smudge(&mut txn), names.len());
        assert_eq!(taken() - before, 1);
        drop(txn);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// The whole second of the creation (change) time counts too, where `core.trustctime` and `core.checkstat` say so:
    /// a racy entry whose file has the same size and modification time but another creation second is left alone, with
    /// nothing read, though the content differs (a file replaced by a copy that kept its times).
    #[test]
    fn a_racy_entry_whose_creation_second_differs_is_not_read() {
        let (top, ahead) = racy_repository("smudge-ctime", &[("a.txt", "aaaa")]);
        Repository::open(&top).unwrap().config().unwrap().set_bool("core.trustctime", true).unwrap();
        std::fs::write(top.join("a.txt"), "bbbb").unwrap();
        set_time(&top.join("a.txt"), ahead);
        let mut txn = IndexTxn::begin(&top, "test").unwrap();
        let mut entry = txn.index.get_path(Path::new("a.txt"), 0).unwrap();
        // the entry's creation second is long before the file's own
        entry.ctime = git2::IndexTime::new(1_000_000, 0);
        txn.index.add(&entry).unwrap();
        assert_eq!(smudge(&mut txn), 0, "the stat data differ: the file is not to be read");
        assert_eq!(size_of(&txn, "a.txt"), 4, "the entry keeps its stat data");
        // the same entry with the file's own creation second is read and smudged, as the test before this one shows
        drop(txn);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// An edit must never turn into "clean": an entry whose blob is not in the object store is smudged all the same
    /// (Git only writes the size 0), not left with its size because the index refused the replacement.
    #[test]
    fn a_racy_entry_whose_blob_is_missing_is_still_smudged() {
        let (top, ahead) = racy_repository("smudge-missing", &[("a.txt", "aaaa")]);
        let id =
            Repository::open(&top).unwrap().index().unwrap().get_path(Path::new("a.txt"), 0).unwrap().id.to_string();
        let loose = top.join(".git").join("objects").join(&id[..2]).join(&id[2..]);
        let mut permissions = std::fs::metadata(&loose).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&loose, permissions).unwrap();
        std::fs::remove_file(&loose).unwrap();
        std::fs::write(top.join("a.txt"), "bbbb").unwrap();
        set_time(&top.join("a.txt"), ahead);
        let mut txn = IndexTxn::begin(&top, "test").unwrap();
        assert_eq!(smudge(&mut txn), 1);
        assert_eq!(size_of(&txn, "a.txt"), 0, "the edit must not stay hidden behind a clean entry");
        drop(txn);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// A file another program holds open exclusively cannot be read, but `lstat` still tells its size: when that
    /// differs from the entry's, Git leaves the entry as it is.
    #[cfg(windows)]
    #[test]
    fn a_racy_file_held_by_another_program_with_another_size_is_left_alone() {
        use std::os::windows::fs::OpenOptionsExt;
        let (top, ahead) = racy_repository("smudge-held", &[("a.txt", "aaaa")]);
        std::fs::write(top.join("a.txt"), "aaaaaa").unwrap();
        set_time(&top.join("a.txt"), ahead);
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(top.join("a.txt")).unwrap();
        let mut txn = IndexTxn::begin(&top, "test").unwrap();
        smudge(&mut txn);
        assert_eq!(size_of(&txn, "a.txt"), 4, "another size: Git leaves the entry");
        drop(held);
        drop(txn);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// A named pipe in the place of a racy file is not opened (that would wait for a writer with `index.lock` held).
    #[cfg(unix)]
    #[test]
    fn a_pipe_in_the_place_of_a_racy_file_is_not_opened() {
        let (top, _) = racy_repository("smudge-fifo", &[("a.txt", "aaaa")]);
        std::fs::remove_file(top.join("a.txt")).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(top.join("a.txt")).status().unwrap().success());
        let mut txn = IndexTxn::begin(&top, "test").unwrap();
        smudge(&mut txn);
        assert_eq!(size_of(&txn, "a.txt"), 4, "a changed kind is a change Git sees at once");
        drop(txn);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// An entry this transaction made from the file is not compared with it again at the write.
    #[test]
    fn a_file_staged_in_this_transaction_is_not_read_again() {
        let (top, ahead) = racy_repository("smudge-fresh", &[("a.txt", "aaaa")]);
        std::fs::write(top.join("b.txt"), "new file").unwrap();
        set_time(&top.join("b.txt"), ahead);
        let mut txn = IndexTxn::begin(&top, "test").unwrap();
        txn.stage("b.txt").unwrap();
        assert_eq!(smudge(&mut txn), 1, "a.txt (from the index) is read, b.txt (staged just now) is not");
        assert_eq!(size_of(&txn, "b.txt"), 8);
        drop(txn);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// libgit2 smudges racily clean entries of an index that belongs to a repository when it writes it, by diffing each
    /// file with its object (about 3 ms an entry). The private copy must not look older than the entries: it is as new
    /// as the moment it was made, while `smudge_racy` uses the time of the original.
    #[test]
    fn the_private_copy_is_not_older_than_the_files() {
        let (top, ahead) = racy_repository("smudge-copy-time", &[("a.txt", "aaaa")]);
        let index = top.join(".git").join("index");
        let old = SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options().write(true).open(&index).unwrap().set_modified(old).unwrap();
        let txn = IndexTxn::begin(&top, "test").unwrap();
        let copy_time = std::fs::metadata(&txn.guard.work).unwrap().modified().unwrap();
        assert!(copy_time > old + Duration::from_secs(3000), "the copy has the original's old time: {copy_time:?}");
        assert!(
            txn.index_seconds
                .is_some_and(|s| s < ahead.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64)
        );
        drop(txn);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// A write that changes no file of the checkout has no copy before its end, and none stays. libgit2, which has no time of a
    /// file that is not there, leaves the entries as they are, also those as new as the index.
    #[test]
    fn a_write_of_the_index_alone_has_no_copy_before_its_end() {
        let (top, ahead) = racy_repository("index-alone", &[("a.txt", "aaaa"), ("b.txt", "bbbb")]);
        std::fs::write(top.join("a.txt"), "cccc").unwrap();
        set_time(&top.join("a.txt"), ahead);
        let git_dir = top.join(".git");
        let names = || {
            let all = std::fs::read_dir(&git_dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap());
            let mut names: Vec<String> = all.filter(|name| name.starts_with("index")).collect();
            names.sort();
            names
        };
        let before = std::fs::read(git_dir.join("index")).unwrap();
        let mut txn = IndexTxn::begin_index_only(&Rc::new(Repository::open(&top).unwrap()), "test").unwrap();
        assert_eq!(names(), ["index", "index.lock"]);
        txn.index.write().unwrap();
        assert_eq!((size_of(&txn, "a.txt"), size_of(&txn, "b.txt")), (4, 4));
        assert_eq!(names().len(), 3, "{:?}", names());
        drop(txn);
        assert_eq!(names(), ["index"]);
        assert_eq!(std::fs::read(git_dir.join("index")).unwrap(), before);
        // and the write itself marks what has changed behind the index's back
        let mut txn = IndexTxn::begin_index_only(&Rc::new(Repository::open(&top).unwrap()), "test").unwrap();
        txn.index.remove_path(Path::new("b.txt")).unwrap();
        assert!(txn.commit_if_changed().unwrap());
        let index = Repository::open(&top).unwrap().index().unwrap();
        assert_eq!((index.len(), index.get(0).unwrap().file_size), (1, 0));
        assert_eq!(names(), ["index"]);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// Entries for `names` with one stored blob, as HEAD's tree would name them.
    fn restored(top: &Path, names: &[String]) -> Vec<IndexEntry> {
        let repo = Repository::open(top).unwrap();
        let id = repo.blob(b"from head\n").unwrap();
        names
            .iter()
            .map(|name| IndexEntry {
                ctime: git2::IndexTime::new(0, 0),
                mtime: git2::IndexTime::new(0, 0),
                dev: 0,
                ino: 0,
                mode: 0o100644,
                uid: 0,
                gid: 0,
                file_size: 0,
                id,
                flags: 0,
                flags_extended: 0,
                path: name.as_bytes().to_vec(),
            })
            .collect()
    }

    /// Many entries go in through the index with no repository (no lookup of each id); `core.ignorecase` (the default
    /// on Windows) does not turn that off for names the index spells as they come. The timing tests show the speed.
    #[test]
    fn add_trusted_enters_many_entries_and_keeps_the_case_rules() {
        let (top, _) = racy_repository("add-trusted", &[]);
        Repository::open(&top).unwrap().config().unwrap().set_bool("core.ignorecase", true).unwrap();
        let first: Vec<String> = (0..80).map(|n| format!("D/f{n}.txt")).collect();
        let mut txn = IndexTxn::begin(&top, "test").unwrap();
        txn.add_trusted(&restored(&top, &first)).unwrap();
        assert_eq!(txn.index.len(), 80);
        // names spelled in another case than the index has take the ordinary way (this index compares names exactly, as
        // it did before: `stage` does the case work itself), and new names are added
        let again: Vec<String> =
            (0..80).map(|n| format!("d/f{n}.txt")).chain((0..10).map(|n| format!("e/g{n}.txt"))).collect();
        txn.add_trusted(&restored(&top, &again)).unwrap();
        assert_eq!(txn.index.len(), 170);
        // an index with no repository is not what the caller sees: the transaction's own index validates what it adds
        assert!(txn.index.get_path(Path::new("e/g3.txt"), 0).is_some());
        drop(txn);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// The index of a transaction tells capitals apart, also where `core.ignorecase` is on: an entry `dir/a` leaves `Dir/a` alone,
    /// and the tree of `Dir` that the index remembers. The tree that is written next has exactly the files of the index. (An index
    /// that has the setting would put `dir/a` in the place of `Dir/a`.)
    #[test]
    fn an_entry_in_other_capitals_leaves_the_other_one_and_its_tree_alone() {
        let one = |top: &Path, name: &str| restored(top, &[name.to_string()]).remove(0);
        type Edit = fn(&mut IndexTxn, IndexEntry);
        let edits: [Edit; 2] = [
            |txn, entry| txn.add_trusted(&[entry]).unwrap(),
            |txn, entry| txn.without_repository(|index| index.add(&entry)).unwrap(),
        ];
        for edit in edits {
            let (top, _) = racy_repository("other-capitals", &[]);
            Repository::open(&top).unwrap().config().unwrap().set_bool("core.ignorecase", true).unwrap();
            let mut txn = IndexTxn::begin(&top, "test").unwrap();
            for name in ["Dir/a", "Dir/b", "top"] {
                edit(&mut txn, one(&top, name));
            }
            txn.write_tree().unwrap();
            let tree_of_dir = |txn: &IndexTxn| {
                let (bytes, ids) = (txn.index.tree_cache().unwrap(), Format::of(&txn.repo).unwrap());
                let nodes = super::super::index_tree::whole(&bytes, ids).unwrap();
                let dir = nodes.root().children().find(|node| node.name() == b"Dir").unwrap();
                (dir.entries(), dir.id().to_vec())
            };
            let before = tree_of_dir(&txn);
            assert_eq!(before.0, 2);
            edit(&mut txn, IndexEntry { mode: 0o100755, ..one(&top, "dir/a") });
            assert_eq!(tree_of_dir(&txn), before);
            let tree = txn.write_tree().unwrap();
            let mut files = Vec::new();
            let walked = txn.repo.find_tree(tree).unwrap().walk(git2::TreeWalkMode::PreOrder, |folder, entry| {
                if entry.kind() == Some(git2::ObjectType::Blob) {
                    files.push((format!("{folder}{}", entry.name().unwrap()), entry.filemode()));
                }
                git2::TreeWalkResult::Ok
            });
            walked.unwrap();
            let all = [("Dir/a", 0o100644), ("Dir/b", 0o100644), ("dir/a", 0o100755), ("top", 0o100644)];
            assert_eq!(files, all.map(|(name, mode)| (name.to_string(), mode)));
            drop(txn);
            let _ = std::fs::remove_dir_all(&top);
        }
    }
}
