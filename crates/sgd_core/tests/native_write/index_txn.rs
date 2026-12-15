//! PROTOTYPE of the owned index lock ("index transaction"), self-contained so that both the tests and
//! `examples/write_probe.rs` (through `#[path]`) use the very same code.
//!
//! What it does, and why (all of it is covered by tests in `owned_lock.rs`):
//! - It takes `index.lock` with an exclusive create, the protocol Git uses, *before* it reads the index, and holds it
//!   until the final rename. A competing Git or libgit2 writer fails cleanly meanwhile, and no update is lost.
//! - It uses a fresh `Repository` per write, so no long-lived handle keeps an `Index` that points at `index.lock`.
//! - The copy in the lock file keeps the modification time of the index it was copied from: libgit2 judges
//!   "racily clean" entries against it.
//! - `Index::open(index.lock)` + `set_index` leaves libgit2's index settings (ignore case, file mode, symlinks) at
//!   zero, and git2 cannot call `git_index_set_caps`. `stage` therefore applies Git's rules itself.
//! - The final rename is retried for a bounded time on Windows sharing violations (libgit2 retries 10 times).
//! - A lock that somebody else holds is never removed.
#![allow(dead_code)]

use git2::{Error, ErrorClass, ErrorCode, Index, IndexEntry, IndexTime, Repository};
use std::io::Write;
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

/// Removes the lock unless the transaction was committed.
struct LockGuard {
    lock: PathBuf,
    done: bool,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.lock);
        }
    }
}

pub struct IndexTxn {
    /// A repository handle of its own, whose index is the locked copy.
    pub repo: Repository,
    pub index: Index,
    pub settings: Settings,
    guard: LockGuard,
    target: PathBuf,
}

/// An index with no entries, as libgit2 writes it (the only valid content for a missing index file).
fn empty_index_bytes(dir: &Path) -> Result<Vec<u8>, Error> {
    let scratch = dir.join(format!("index.txn-empty-{}", std::process::id()));
    let _ = std::fs::remove_file(&scratch);
    let result = (|| {
        let mut empty = Index::open(&scratch)?;
        empty.write()?;
        std::fs::read(&scratch).map_err(|e| io_error(&e))
    })();
    let _ = std::fs::remove_file(&scratch);
    result
}

impl IndexTxn {
    /// Takes `index.lock` of the repository at `dir` (a working directory) and opens its index from the lock file.
    /// `Locked` when somebody else holds it; nothing is changed then.
    pub fn begin(dir: &Path) -> Result<IndexTxn, Error> {
        let repo = Repository::open(dir)?;
        let target = repo.path().join("index");
        let lock = repo.path().join("index.lock");
        let mut file = match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(Error::new(ErrorCode::Locked, ErrorClass::Index, format!("{} exists", lock.display())));
            }
            Err(e) => return Err(io_error(&e)),
        };
        // From here on the guard removes the lock on any failure.
        let guard = LockGuard { lock: lock.clone(), done: false };
        match std::fs::read(&target) {
            Ok(bytes) => file.write_all(&bytes).map_err(|e| io_error(&e))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                file.write_all(&empty_index_bytes(repo.path())?).map_err(|e| io_error(&e))?
            }
            Err(e) => return Err(io_error(&e)),
        }
        if let Ok(modified) = std::fs::metadata(&target).and_then(|m| m.modified()) {
            file.set_modified(modified).map_err(|e| io_error(&e))?;
        }
        drop(file);
        let mut index = Index::open(&lock)?;
        repo.set_index(&mut index)?;
        let settings = Settings::read(&repo);
        Ok(IndexTxn { repo, index, settings, guard, target })
    }

    /// `begin`, retrying only while the lock is held by somebody else, for at most `budget`. A lock that outlives the
    /// budget is reported, never removed.
    pub fn begin_retry(dir: &Path, budget: Duration) -> Result<IndexTxn, Error> {
        let started = Instant::now();
        loop {
            match IndexTxn::begin(dir) {
                Err(e) if e.code() == ErrorCode::Locked && started.elapsed() < budget => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                other => return other,
            }
        }
    }

    pub fn lock_path(&self) -> &Path {
        &self.guard.lock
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
        let path = existing.as_ref().map(|e| String::from_utf8_lossy(&e.path).into_owned());
        let path = match path {
            Some(p) => p,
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
        let tree = self.repo.head()?.peel_to_tree()?;
        match tree.get_path(Path::new(relative)) {
            Ok(found) => {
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
                    flags: relative.len().min(0xFFF) as u16,
                    flags_extended: 0,
                    path: relative.as_bytes().to_vec(),
                };
                self.index.add(&entry)
            }
            Err(e) if e.code() == ErrorCode::NotFound => self.index.remove_path(Path::new(relative)),
            Err(e) => Err(e),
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

    /// The stage-0 entry for `relative`: exact, or (with `core.ignorecase`) the one that differs only in case.
    fn existing(&self, relative: &str) -> Option<IndexEntry> {
        if let Some(entry) = self.index.get_path(Path::new(relative), 0) {
            return Some(entry);
        }
        if !self.settings.ignorecase {
            return None;
        }
        let wanted = self.adjust_dirname_case(relative).to_lowercase();
        self.index
            .iter()
            .find(|e| (e.flags >> 12) & 3 == 0 && String::from_utf8_lossy(&e.path).to_lowercase() == wanted)
    }

    /// Git's `adjust_dirname_case`: directory components take the spelling the index already has.
    fn adjust_dirname_case(&self, relative: &str) -> String {
        let components: Vec<&str> = relative.split('/').collect();
        let mut out = String::new();
        for (i, component) in components.iter().enumerate() {
            if i + 1 == components.len() {
                out.push_str(component);
                break;
            }
            let wanted = format!("{out}{component}/").to_lowercase();
            let count = wanted.chars().count();
            let found = self
                .index
                .iter()
                .map(|e| String::from_utf8_lossy(&e.path).into_owned())
                .find(|p| p.to_lowercase().starts_with(&wanted));
            match found {
                Some(path) => out.push_str(&path.chars().take(count).collect::<String>()),
                None => {
                    out.push_str(component);
                    out.push('/');
                }
            }
        }
        out
    }

    /// Writes the edited index into the lock file and moves the lock over `index`. The lock is removed on failure
    /// (the index is then unchanged).
    pub fn commit(mut self) -> Result<(), Error> {
        self.index.write()?;
        rename_with_retry(&self.guard.lock, &self.target, Duration::from_millis(300))?;
        self.guard.done = true;
        Ok(())
    }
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
