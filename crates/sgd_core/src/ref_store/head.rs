//! `HEAD` under its own lock, the way Git moves it: `HEAD.lock` is created exclusively, the value is checked while the
//! lock is ours, the new content is written into the lock file and renamed over `HEAD`, and the reflog line is appended.
//!
//! libgit2's `reference_symbolic_matching` does the same for one update, but it takes the lock only at the end. A write
//! that has already changed files (a switch) needs the answer "is HEAD still what I started from, and can I move it?"
//! *before* it changes anything, and the lock held from then on so nobody can move HEAD underneath it.

use super::identity::Ident;
use super::refs::{HeadState, moved};
use crate::native_write::flush;
use crate::process::git_error;
use anyhow::Result;
use git2::{Oid, Repository};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// One line of a reflog: `<old> <new> <who> <now> <zone>\t<message>`.
pub(crate) fn now_line(old: Oid, new: Oid, who: &Ident, message: &str) -> String {
    let now = git2::Time::new(
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0),
        git2::Signature::now("x", "x@x").map(|s| s.when().offset_minutes()).unwrap_or(0),
    );
    let offset = now.offset_minutes();
    let zone = format!("{}{:02}{:02}", if offset < 0 { '-' } else { '+' }, offset.abs() / 60, offset.abs() % 60);
    // Git writes the tab only before a message
    let tab = if message.is_empty() { "" } else { "\t" };
    format!("{old} {new} {} <{}> {} {zone}{tab}{message}\n", who.name, who.email, now.seconds())
}

/// What goes into HEAD's reflog.
pub(crate) struct LogEntry<'a> {
    pub old: Oid,
    pub new: Oid,
    pub who: &'a Ident,
    pub message: &'a str,
}

/// `HEAD.lock` of one worktree's Git folder, held until [`HeadLock::write_symref`], [`HeadLock::write_detached`] or the
/// drop (which removes the lock and leaves HEAD as it was).
pub(crate) struct HeadLock {
    lock: PathBuf,
    head: PathBuf,
    admin: PathBuf,
    log_all: bool,
    done: bool,
    /// A test's "the process died here" (`set_failpoint`): the lock stays, as it would.
    died: std::cell::Cell<bool>,
}

impl Drop for HeadLock {
    fn drop(&mut self) {
        if !self.done && !self.died.get() {
            let _ = std::fs::remove_file(&self.lock);
        }
    }
}

impl HeadLock {
    /// Locks the HEAD of `repo`'s own worktree. A lock somebody else holds is `LockHeld`, left alone.
    pub fn take(repo: &Repository, operation: &str) -> Result<HeadLock> {
        let log_all = repo.config().ok().and_then(|c| c.get_bool("core.logallrefupdates").ok()).unwrap_or(true);
        HeadLock::take_in(repo.path(), operation, log_all)
    }

    /// Locks the HEAD in the Git folder `admin` (a worktree's own folder, or the common one for the main worktree).
    pub fn take_in(admin: &Path, operation: &str, log_all: bool) -> Result<HeadLock> {
        let head = admin.join("HEAD");
        let lock = admin.join("HEAD.lock");
        match super::lock_file::create_exclusive(&lock) {
            Ok(file) => drop(file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(super::lock_error(operation, "HEAD.lock"));
            }
            Err(e) => return Err(git_error(format!("fatal: unable to create HEAD.lock: {e}"), 128)),
        }
        Ok(HeadLock { lock, head, admin: admin.to_path_buf(), log_all, done: false, died: Default::default() })
    }

    /// The raw content of HEAD (trimmed), read under the lock.
    pub fn content(&self) -> String {
        super::head_text(&self.admin).unwrap_or_default().trim().to_string()
    }

    /// Fails with "HEAD moved" unless HEAD is still `expected`.
    pub fn verify(&self, expected: &HeadState) -> Result<()> {
        let wanted = match expected {
            HeadState::Branch { name, .. } => format!("ref: refs/heads/{name}"),
            HeadState::Detached(id) => id.to_string(),
        };
        if self.content() == wanted { Ok(()) } else { Err(moved("HEAD")) }
    }

    /// Fails with "HEAD moved" unless HEAD is still the symbolic reference `ref: <target>`.
    pub fn verify_symref(&self, target: &str) -> Result<()> {
        if self.content() == format!("ref: {target}") { Ok(()) } else { Err(moved("HEAD")) }
    }

    /// `symref`: HEAD is pointed at a branch (Git: `create_symref`), otherwise detached (`update_ref`); the two fail in
    /// different words.
    fn replace(&mut self, text: &str, symref: bool) -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&self.lock)
            .map_err(|e| git_error(format!("fatal: cannot write HEAD.lock: {e}"), 128))?;
        std::io::Write::write_all(&mut file, text.as_bytes())
            .and_then(|()| flush::file(&file, flush::Own::Head))
            .map_err(|e| git_error(format!("fatal: cannot write HEAD.lock: {e}"), 128))?;
        drop(file);
        super::index_txn::rename_with_retry(&self.lock, &self.head, Duration::from_millis(300)).map_err(|_| {
            if symref {
                git_error("error: couldn't set 'HEAD'\nfatal: unable to update HEAD", 128)
            } else {
                git_error("fatal: update_ref failed for ref 'HEAD': couldn't set 'HEAD'", 128)
            }
        })?;
        self.done = true;
        Ok(())
    }

    fn log(&self, entry: &LogEntry<'_>) {
        let path = self.admin.join("logs").join("HEAD");
        if !self.log_all && !path.exists() {
            return;
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new().append(true).create(true).open(&path) {
            let _ = std::io::Write::write_all(
                &mut file,
                now_line(entry.old, entry.new, entry.who, entry.message).as_bytes(),
            );
        }
    }

    /// HEAD becomes `ref: refs/heads/<branch>`; the reflog line is appended when given.
    pub fn write_symref(mut self, branch: &str, entry: Option<LogEntry<'_>>) -> Result<()> {
        self.replace(&format!("ref: refs/heads/{branch}\n"), true)?;
        if let Some(entry) = entry {
            self.log(&entry);
        }
        Ok(())
    }

    /// HEAD becomes the commit `id` (detached): its 40 hex digits and a newline, as Git writes them; the reflog line is
    /// appended when given. The same lock, the same rename and the same failures as [`HeadLock::write_symref`]; `HEAD`
    /// is left as it was when any of them fails.
    pub fn write_detached(mut self, id: Oid, entry: Option<LogEntry<'_>>) -> Result<()> {
        self.replace(&format!("{id}\n"), false)?;
        if let Some(entry) = entry {
            self.log(&entry);
        }
        Ok(())
    }

    /// Carries out `batch` while HEAD is locked: what the caller verified of HEAD holds until it is written.
    pub fn update(&self, repo: &Repository, batch: &super::Batch<'_>) -> Result<()> {
        self.died.set(true);
        let step = super::failpoint("head:locked");
        self.died.set(false);
        step.map_err(|e| git_error(format!("fatal: {e}"), 128))?;
        super::update(repo, batch)
    }

    /// The lock file, for the owner file of a switch.
    pub fn lock_file(&self) -> &Path {
        &self.lock
    }

    /// Appends a reflog line without changing HEAD (the worktree Git runs in also logs the removal of a renamed branch).
    pub fn append_log(&self, entry: &LogEntry<'_>) {
        self.log(entry);
    }
}

/// For tests outside the crate: detaches the HEAD of the Git folder `admin` (a worktree's own folder, or the common
/// one) at `new` with one reflog line, as `git checkout --detach` does.
#[doc(hidden)]
pub fn detach_head_for_tests(admin: &Path, old: Oid, new: Oid, who: &Ident, message: &str) -> Result<()> {
    let lock = HeadLock::take_in(admin, "detach HEAD", true)?;
    lock.write_detached(new, Some(LogEntry { old, new, who, message }))
}
