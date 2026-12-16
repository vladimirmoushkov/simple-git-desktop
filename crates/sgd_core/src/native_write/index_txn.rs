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
//! - It uses a fresh `Repository` per write, so no long-lived handle keeps an `Index` that points at a temporary file.
//! - The copy keeps the modification time of the index it was copied from: libgit2 judges "racily clean" entries
//!   against the file it opened.
//! - An index opened from a file other than `.git/index` has no settings (ignore case, file mode, symlinks all
//!   zero), and git2 cannot call `git_index_set_caps`. `stage` therefore applies Git's rules itself (`ce_mode_from_stat`
//!   and the case-insensitive alias rule; ASCII folding only, as Git does).
//! - The final renames are retried for a bounded time on Windows sharing violations (libgit2 retries 10 times).
//! - A missing index file is an empty index. An index libgit2 cannot read (a `link` split index, an `sdir` sparse
//!   index, an unknown mandatory extension) is declined *before* any file is created.

use crate::process::unsupported_error;
use anyhow::Result;
use git2::{Error, ErrorClass, ErrorCode, Index, IndexEntry, IndexTime, Repository};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const ASSUME_VALID: u16 = 0x8000;
const MODE_LINK: u32 = 0o120000;
const MODE_FILE: u32 = 0o100644;
const MODE_EXEC: u32 = 0o100755;

fn is_regular(mode: u32) -> bool {
    mode == MODE_FILE || mode == MODE_EXEC
}

/// The three `core.*` switches that decide how Git turns a file into an index entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub filemode: bool,
    pub symlinks: bool,
    pub ignorecase: bool,
}

impl Settings {
    pub fn read(repo: &Repository) -> Settings {
        let config = repo.config().ok();
        let get = |key: &str, default: bool| config.as_ref().and_then(|c| c.get_bool(key).ok()).unwrap_or(default);
        Settings {
            filemode: get("core.filemode", true),
            symlinks: get("core.symlinks", true),
            ignorecase: get("core.ignorecase", false),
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
}

impl Drop for Guard {
    fn drop(&mut self) {
        let mut libgit2_lock = self.work.as_os_str().to_owned();
        libgit2_lock.push(".lock");
        let _ = std::fs::remove_file(libgit2_lock);
        let _ = std::fs::remove_file(&self.work);
        if !self.done {
            let _ = std::fs::remove_file(&self.lock);
        }
    }
}

/// Case folding the way Git does it on a case-insensitive file system: ASCII only. (`to_lowercase` would also fold
/// `K` (Kelvin sign) or `İ`, which Git keeps apart.)
fn fold(bytes: &[u8]) -> Vec<u8> {
    bytes.to_ascii_lowercase()
}

/// Lookup tables for `core.ignorecase`, built once on first use: folded path to the spelling in the index, and folded
/// directory (with its trailing slash) to the spelling the index has for it.
struct Fold {
    paths: HashMap<Vec<u8>, Vec<u8>>,
    dirs: HashMap<Vec<u8>, Vec<u8>>,
}

impl Fold {
    fn build(index: &Index) -> Fold {
        let mut fold = Fold { paths: HashMap::new(), dirs: HashMap::new() };
        for entry in index.iter() {
            fold.add(&entry);
        }
        fold
    }

    fn add(&mut self, entry: &IndexEntry) {
        if (entry.flags >> 12) & 3 == 0 {
            self.paths.entry(fold(&entry.path)).or_insert_with(|| entry.path.clone());
        }
        for (at, byte) in entry.path.iter().enumerate() {
            if *byte == b'/' {
                let prefix = &entry.path[..=at];
                self.dirs.entry(fold(prefix)).or_insert_with(|| prefix.to_vec());
            }
        }
    }
}

/// Which blob Git would store for the bytes read from a path (see [`IndexTxn::smudge_racy`]).
pub type BlobIdOf<'a> = dyn FnMut(&Repository, &Index, &str, Vec<u8>, &IndexEntry) -> Option<git2::Oid> + 'a;

pub struct IndexTxn {
    /// A repository handle of its own, whose index is the locked copy.
    pub repo: Repository,
    pub index: Index,
    pub settings: Settings,
    guard: Guard,
    target: PathBuf,
    fold: Option<Fold>,
    /// The index file's bytes as they were when the transaction began (for "did anything change").
    before: Option<Vec<u8>>,
    /// The modification time (whole seconds) of the index file that was read: what Git calls the index's timestamp.
    index_seconds: Option<i64>,
    /// Whether the racily clean entries have been looked at (`smudge_racy`).
    smudged: bool,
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

fn is_sweepable(name: &str) -> bool {
    name.starts_with("index.sgd-")
}

fn sweep(git_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(git_dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_sweepable(&name) {
            continue;
        }
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if old.is_some_and(|age| age.as_secs() > 3600) {
            let _ = std::fs::remove_file(entry.path());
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

/// `dir` with every link in it followed (a junction, a folder link), as a path libgit2 and Windows programs take: the
/// verbatim `\\?\` prefix of `canonicalize` is dropped when the path is a plain drive path. `dir` itself when it cannot be
/// resolved (the open then says why).
pub(crate) fn resolved_folder(dir: &Path) -> std::path::PathBuf {
    let Ok(resolved) = std::fs::canonicalize(dir) else { return dir.to_path_buf() };
    #[cfg(windows)]
    {
        let text = resolved.to_string_lossy();
        if let Some(plain) = text.strip_prefix(r"\\?\") {
            let drive = plain.as_bytes();
            if drive.len() >= 3 && drive[0].is_ascii_alphabetic() && drive[1] == b':' && drive[2] == b'\\' {
                return std::path::PathBuf::from(plain);
            }
        }
    }
    resolved
}

impl IndexTxn {
    /// Takes `index.lock` of the checkout at `dir` and opens its index from a private copy. `operation` names the
    /// write in the errors ("commit"). A lock somebody else holds is `LockHeld`; nothing is changed then.
    pub fn begin(dir: &Path, operation: &str) -> Result<IndexTxn> {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        // The checkout is opened by the folder it really is in: a junction or a folder link in its path would make
        // every file made below (`index.lock`, the private copy) fail as "exists" on systems that answer so, and
        // libgit2's own lock files the same.
        let dir = resolved_folder(dir);
        let repo =
            Repository::open(&dir).map_err(|e| crate::process::git_error(format!("fatal: {}", e.message()), 128))?;
        let git_dir = repo.path().to_path_buf();
        let target = git_dir.join("index");
        let lock = git_dir.join("index.lock");
        let unreadable = |e: &Error| {
            unsupported_error(
                operation.to_string(),
                format!("the index cannot be read by this engine ({}); nothing was changed", e.message()),
            )
        };
        let read_index = || -> Result<Option<Vec<u8>>> {
            match std::fs::read(&target) {
                Ok(bytes) => {
                    Index::open(&target).map_err(|e| unreadable(&e))?;
                    Ok(Some(bytes))
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(crate::process::git_error(format!("fatal: {e}"), 128)),
            }
        };
        // A first look, before any file is created: an index this engine cannot read is declined without a trace.
        read_index()?;
        sweep(&git_dir);
        run_before_lock_hook();
        match super::lock_file::create_exclusive_with(&lock, create_new) {
            Ok(file) => drop(file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(super::lock_error(operation, "index.lock"));
            }
            Err(e) => return Err(crate::process::git_error(format!("fatal: unable to create index.lock: {e}"), 128)),
        }
        let work = git_dir.join(format!(
            "index.sgd-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        // From here on the guard removes what we created on any failure.
        let guard = Guard { lock, work: work.clone(), done: false };
        // The index is read now that the lock is ours: a `git add` or `git pull` that finished before this point is part
        // of what we edit, and nobody can change the file until we are done.
        let before = read_index()?;
        if let Some(bytes) = &before {
            let mut file = super::lock_file::create_exclusive_with(&work, create_new).map_err(|e| io_anyhow(&e))?;
            std::io::Write::write_all(&mut file, bytes).map_err(|e| io_anyhow(&e))?;
            if let Ok(modified) = std::fs::metadata(&target).and_then(|m| m.modified()) {
                file.set_modified(modified).map_err(|e| io_anyhow(&e))?;
            }
        }
        let index_seconds = before
            .as_ref()
            .and_then(|_| std::fs::metadata(&target).and_then(|m| m.modified()).ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);
        let mut index = Index::open(&work).map_err(|e| unreadable(&e))?;
        repo.set_index(&mut index).map_err(|e| unreadable(&e))?;
        let settings = Settings::read(&repo);
        Ok(IndexTxn { repo, index, settings, guard, target, fold: None, before, index_seconds, smudged: false })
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

    /// After entries were removed: the case spelling of the folders is read from the index again when it is next needed.
    pub fn forget_folder_spellings(&mut self) {
        self.fold = None;
    }

    fn fold(&mut self) -> &mut Fold {
        if self.fold.is_none() {
            self.fold = Some(Fold::build(&self.index));
        }
        self.fold.as_mut().unwrap()
    }

    /// Stage `paths` of the working tree the way `git add` does, after refusing (by name, with nothing staged) any
    /// path that has a `filter` or a `working-tree-encoding`: a clean filter such as Git LFS's must run, and it does
    /// not here. This is the entry point for a caller that stages files from the working folder; [`IndexTxn::stage`]
    /// itself does not look at attributes.
    pub fn stage_paths(&mut self, git: &crate::Git, operation: &str, paths: &[&str]) -> anyhow::Result<()> {
        super::guards::refuse_filtered_staging(git, &self.repo, &self.index, operation, paths)?;
        for path in paths {
            self.stage(path).map_err(|error| super::fatal(&error))?;
        }
        Ok(())
    }

    /// Stage a path of the working tree the way `git add` does.
    pub fn stage(&mut self, relative: &str) -> Result<(), Error> {
        let existing = self.existing(relative);
        // `git add` does not even look at an assume-unchanged file.
        if let Some(entry) = &existing
            && entry.flags & ASSUME_VALID != 0
        {
            return Ok(());
        }
        let path = match &existing {
            Some(entry) => String::from_utf8_lossy(&entry.path).into_owned(),
            None if self.settings.ignorecase => self.adjust_dirname_case(relative),
            None => relative.to_string(),
        };
        self.index.add_path(Path::new(&path))?;
        let Some(mut entry) = self.index.get_path(Path::new(&path), 0) else { return Ok(()) };
        let wanted = self.mode_like_git(existing.as_ref().map(|e| e.mode), entry.mode);
        if wanted != entry.mode {
            entry.mode = wanted;
            self.index.add(&entry)?;
        }
        if self.settings.ignorecase
            && let Some(entry) = self.index.get_path(Path::new(&path), 0)
        {
            self.fold().add(&entry);
        }
        Ok(())
    }

    /// `stage`, for a file whose blob `id` the caller has already stored (read, converted, written): `stat` is the
    /// file's own `symlink_metadata` (a regular file). The entry gets the file's stat data and the mode, the case
    /// spelling and the symbolic-link rules of `stage`, but libgit2 does not look at the file again: its per-file
    /// attribute and ignore lookups cost about 4 ms each on Windows, ten times the time of reading and hashing it.
    /// A conflicted path is resolved by it.
    pub fn stage_stored(&mut self, relative: &str, id: git2::Oid, stat: &std::fs::Metadata) -> Result<(), Error> {
        let existing = self.existing(relative);
        if let Some(entry) = &existing
            && entry.flags & ASSUME_VALID != 0
        {
            return Ok(());
        }
        let path = match &existing {
            Some(entry) => entry.path.clone(),
            None if self.settings.ignorecase => self.adjust_dirname_case(relative).into_bytes(),
            None => relative.as_bytes().to_vec(),
        };
        if existing.is_none() {
            // `git add` of a conflicted path resolves it: the stages go to the resolve-undo extension, as libgit2's
            // `add_bypath` (and `remove_bypath`) do.
            let name = String::from_utf8_lossy(&path).into_owned();
            if (1..=3).any(|stage| self.index.get_path(Path::new(&name), stage).is_some()) {
                self.index.remove_path(Path::new(&name))?;
            }
        }
        let from_stat = if file_is_executable(stat) { MODE_EXEC } else { MODE_FILE };
        let mut entry = stat_entry(stat);
        entry.mode = self.mode_like_git(existing.as_ref().map(|e| e.mode), from_stat);
        entry.path = path;
        entry.id = id;
        self.index.add(&entry)?;
        if self.settings.ignorecase
            && let Some(entry) = self.index.get_path(Path::new(&String::from_utf8_lossy(&entry.path).into_owned()), 0)
        {
            self.fold().add(&entry);
        }
        Ok(())
    }

    /// Only `Index::add_path`: what an index with no settings does by itself (the negative control of the tests).
    pub fn stage_raw(&mut self, relative: &str) -> Result<(), Error> {
        self.index.add_path(Path::new(relative))
    }

    /// Stage the deletion of a path (case-insensitive when `core.ignorecase` says so).
    pub fn stage_delete(&mut self, relative: &str) -> Result<(), Error> {
        let path = self
            .existing(relative)
            .map(|e| String::from_utf8_lossy(&e.path).into_owned())
            .unwrap_or_else(|| relative.to_string());
        self.index.remove_path(Path::new(&path))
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
        let path = self
            .existing(relative)
            .map(|e| String::from_utf8_lossy(&e.path).into_owned())
            .unwrap_or_else(|| relative.to_string());
        let tree = match self.repo.head() {
            Ok(head) => Some(head.peel_to_tree()?),
            Err(e) if e.code() == ErrorCode::UnbornBranch => None,
            Err(e) => return Err(e),
        };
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
                self.index.add(&entry)
            }
            Some(Err(e)) if e.code() != ErrorCode::NotFound => Err(e),
            _ => self.index.remove_path(Path::new(&path)),
        }
    }

    /// Git's `ce_mode_from_stat`: what mode a regular file gets when the platform cannot tell (or the user told Git
    /// not to trust it). `existing` is the mode of the entry being replaced, `from_stat` what libgit2 computed.
    fn mode_like_git(&self, existing: Option<u32>, from_stat: u32) -> u32 {
        if !self.settings.symlinks && is_regular(from_stat) && existing == Some(MODE_LINK) {
            return MODE_LINK;
        }
        if !self.settings.filemode && is_regular(from_stat) {
            return match existing {
                Some(mode) if is_regular(mode) => mode,
                _ => MODE_FILE,
            };
        }
        from_stat
    }

    /// The stage-0 entry for `relative`: exact, or (with `core.ignorecase`) the one that differs only in ASCII case.
    fn existing(&mut self, relative: &str) -> Option<IndexEntry> {
        if let Some(entry) = self.index.get_path(Path::new(relative), 0) {
            return Some(entry);
        }
        if !self.settings.ignorecase {
            return None;
        }
        let wanted = fold(self.adjust_dirname_case(relative).as_bytes());
        let actual = self.fold().paths.get(&wanted)?.clone();
        self.index.get_path(Path::new(&String::from_utf8_lossy(&actual).into_owned()), 0)
    }

    /// Git's `adjust_dirname_case`: directory components take the spelling the index already has.
    fn adjust_dirname_case(&mut self, relative: &str) -> String {
        if !self.settings.ignorecase {
            return relative.to_string();
        }
        let bytes = relative.as_bytes();
        let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
        let mut start = 0;
        while let Some(slash) = bytes[start..].iter().position(|b| *b == b'/') {
            let end = start + slash + 1;
            let prefix_folded = fold(&[out.as_slice(), &bytes[start..end]].concat());
            match self.fold().dirs.get(&prefix_folded) {
                Some(actual) => out = actual.clone(),
                None => out.extend_from_slice(&bytes[start..end]),
            }
            start = end;
        }
        out.extend_from_slice(&bytes[start..]);
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Git's `ce_smudge_racily_clean_entry`, as it runs before an index is written: an entry whose file was last
    /// modified in the same second as the index file that was read, or later, may have been edited again within the
    /// resolution of the file system and still look unchanged (same size, same time) to a Git that compares whole
    /// seconds (Git for Windows does). If the file's content differs from the entry's blob, the entry's size becomes 0,
    /// which no real file has, so that every later `status`, `diff` or `commit -a` looks at the content. An entry
    /// whose file holds what the entry holds keeps its size; one whose file cannot be read is smudged.
    ///
    /// `blob_id` answers which blob Git would store for `bytes` read from `path` (None: it cannot be told here); the
    /// default, [`IndexTxn::smudge_racy_raw`], hashes the bytes as they are, which smudges a file that Git converts
    /// on its way in (line ends) even when its converted content equals the entry's: harmless, only slower.
    pub fn smudge_racy(&mut self, blob_id: &mut BlobIdOf<'_>) {
        self.smudged = true;
        let (Some(seconds), Some(workdir)) = (self.index_seconds, self.repo.workdir().map(Path::to_path_buf)) else {
            return;
        };
        let mut smudge: Vec<IndexEntry> = Vec::new();
        for entry in self.index.iter() {
            let stage = (entry.flags >> 12) & 3;
            let mode = entry.mode & 0o170000;
            if stage != 0
                || entry.file_size == 0
                || i64::from(entry.mtime.seconds()) < seconds
                || entry.flags & ASSUME_VALID != 0
                || entry.flags_extended & (INTENT_TO_ADD | SKIP_WORKTREE) != 0
                || mode == 0o160000
            {
                continue;
            }
            let name = String::from_utf8_lossy(&entry.path).into_owned();
            let same = read_for_comparison(&workdir.join(&name), mode == 0o120000)
                .and_then(|bytes| blob_id(&self.repo, &self.index, &name, bytes, &entry))
                .is_some_and(|id| id == entry.id);
            if !same {
                smudge.push(entry);
            }
        }
        for mut entry in smudge {
            entry.file_size = 0;
            // (the entry exists and keeps its path, so adding it only replaces it)
            let _ = self.index.add(&entry);
        }
    }

    /// [`IndexTxn::smudge_racy`] with the bytes of a file taken as they are, unless it was done already.
    fn smudge_racy_raw(&mut self) {
        if !self.smudged {
            self.smudge_racy(&mut |_, _, _, bytes, _| git2::Oid::hash_object(git2::ObjectType::Blob, &bytes).ok());
        }
    }

    /// Writes the edited index and moves it into place, unless its bytes equal what was there (then the lock is
    /// released and `index` is untouched, as Git rolls back a lock it does not need). True when the file changed.
    pub fn commit_if_changed(mut self) -> Result<bool, Error> {
        if self.before.is_none() && self.index.is_empty() {
            return Ok(false);
        }
        self.smudge_racy_raw();
        self.index.write()?;
        let after = std::fs::read(&self.guard.work).map_err(|e| io_error(&e))?;
        if self.before.as_deref() == Some(after.as_slice()) {
            return Ok(false);
        }
        let budget = Duration::from_millis(300);
        rename_with_retry(&self.guard.work, &self.guard.lock, budget)?;
        rename_with_retry(&self.guard.lock, &self.target, budget)?;
        self.guard.done = true;
        Ok(true)
    }

    /// Writes the edited index into the copy and moves the copy over the lock and the lock over `index`. The lock is
    /// removed on failure (the index is then unchanged).
    pub fn commit(mut self) -> Result<(), Error> {
        self.smudge_racy_raw();
        self.index.write()?;
        let budget = Duration::from_millis(300);
        rename_with_retry(&self.guard.work, &self.guard.lock, budget)?;
        rename_with_retry(&self.guard.lock, &self.target, budget)?;
        self.guard.done = true;
        Ok(())
    }
}

const INTENT_TO_ADD: u16 = 0x2000;
const SKIP_WORKTREE: u16 = 0x4000;

/// A file bigger than this is not read to compare it: its entry is smudged.
const COMPARE_LIMIT: u64 = 256 * 1024 * 1024;

/// What a file holds as an index entry would hold it: the bytes of a regular file, the target of a link (or, where
/// links are files, the file). None when the path is neither (or is too big): the entry is then smudged.
fn read_for_comparison(path: &Path, link: bool) -> Option<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if link && meta.file_type().is_symlink() {
        let target = std::fs::read_link(path).ok()?;
        return Some(target.to_string_lossy().into_owned().into_bytes());
    }
    if meta.is_file() && meta.len() <= COMPARE_LIMIT { std::fs::read(path).ok() } else { None }
}

fn io_anyhow(error: &std::io::Error) -> anyhow::Error {
    crate::process::git_error(format!("fatal: {error}"), 128)
}

/// `rename` retried for `budget` when Windows reports a sharing violation (somebody has the file open without delete
/// sharing; typically an editor, a terminal's `git status` or an antivirus scan).
pub fn rename_with_retry(from: &Path, to: &Path, budget: Duration) -> Result<(), Error> {
    let started = Instant::now();
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if sharing_violation(&e) && started.elapsed() < budget => {
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => return Err(io_error(&e)),
        }
    }
}

#[cfg(windows)]
fn sharing_violation(error: &std::io::Error) -> bool {
    // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
    error.kind() == std::io::ErrorKind::PermissionDenied || matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

#[cfg(not(windows))]
fn sharing_violation(_: &std::io::Error) -> bool {
    false
}

fn file_is_executable(stat: &std::fs::Metadata) -> bool {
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

/// An index entry with the stat fields libgit2 itself would take from `stat` (the id, mode and path are the caller's).
fn stat_entry(stat: &std::fs::Metadata) -> IndexEntry {
    let time = |t: std::io::Result<std::time::SystemTime>| {
        t.ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(IndexTime::new(0, 0), |d| IndexTime::new(d.as_secs() as i32, d.subsec_nanos()))
    };
    #[allow(unused_mut)]
    let (mut dev, mut ino, mut uid, mut gid) = (0u32, 0u32, 0u32, 0u32);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (dev, ino, uid, gid) = (stat.dev() as u32, stat.ino() as u32, stat.uid(), stat.gid());
    }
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
        file_size: stat.len() as u32,
        id: git2::Oid::ZERO_SHA1,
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
