//! `HEAD` under its own lock, the way Git moves it: `HEAD.lock` is created exclusively, the value is checked while the
//! lock is ours, the new content is written into the lock file and renamed over `HEAD`, and the reflog line is appended.
//!
//! libgit2's `reference_symbolic_matching` does the same for one update, but it takes the lock only at the end. A write
//! that has already changed files (a switch) needs the answer "is HEAD still what I started from, and can I move it?"
//! *before* it changes anything, and the lock held from then on so nobody can move HEAD underneath it.

use super::identity::Ident;
use super::refs::{HeadState, moved};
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
    format!("{old} {new} {} <{}> {} {zone}\t{message}\n", who.name, who.email, now.seconds())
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
}

impl Drop for HeadLock {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.lock);
        }
    }
}

/// Creates the lock file exclusively with `create`. "Already exists" is believed only when the file is there: some systems
/// answer so for a new file made through a junction or a folder link (Windows: 0x80070050), which is not a lock held.
/// Then the file is made once more through the resolved path, and if that is refused the same way, the error says what
/// happened instead of naming a lock nobody holds.
pub(crate) fn create_lock_with(
    lock: &Path,
    create: impl Fn(&Path) -> std::io::Result<std::fs::File>,
) -> std::io::Result<std::fs::File> {
    match create(lock) {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if std::fs::symlink_metadata(lock).is_ok() {
                return Err(error);
            }
            let resolved = lock.parent().and_then(|parent| std::fs::canonicalize(parent).ok());
            let Some(name) = lock.file_name() else { return Err(error) };
            if let Some(resolved) = resolved {
                match create(&resolved.join(name)) {
                    Err(second) if second.kind() == std::io::ErrorKind::AlreadyExists => {
                        if std::fs::symlink_metadata(resolved.join(name)).is_ok() {
                            return Err(second);
                        }
                    }
                    other => return other,
                }
            }
            Err(std::io::Error::other(format!(
                "the system says {} exists, but it is not there ({error})",
                lock.display()
            )))
        }
        other => other,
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
        match create_lock_with(&lock, |path| std::fs::OpenOptions::new().write(true).create_new(true).open(path)) {
            Ok(file) => drop(file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(super::lock_error(operation, "HEAD.lock"));
            }
            Err(e) => return Err(git_error(format!("fatal: unable to create HEAD.lock: {e}"), 128)),
        }
        Ok(HeadLock { lock, head, admin: admin.to_path_buf(), log_all, done: false })
    }

    /// The raw content of HEAD (trimmed), read under the lock.
    pub fn content(&self) -> String {
        std::fs::read_to_string(&self.head).unwrap_or_default().trim().to_string()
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

    fn replace(&mut self, text: &str) -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&self.lock)
            .map_err(|e| git_error(format!("fatal: cannot write HEAD.lock: {e}"), 128))?;
        std::io::Write::write_all(&mut file, text.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|e| git_error(format!("fatal: cannot write HEAD.lock: {e}"), 128))?;
        drop(file);
        super::index_txn::rename_with_retry(&self.lock, &self.head, Duration::from_millis(300))
            .map_err(|e| super::fatal(&e))?;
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
        self.replace(&format!("ref: refs/heads/{branch}\n"))?;
        if let Some(entry) = entry {
            self.log(&entry);
        }
        Ok(())
    }

    /// Appends a reflog line without changing HEAD (the worktree Git runs in also logs the removal of a renamed branch).
    pub fn append_log(&self, entry: &LogEntry<'_>) {
        self.log(entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// N5: "exists" for a file that is not there is not a lock held; made through the resolved path it works.
    #[test]
    fn a_phantom_exists_through_a_link_is_not_a_held_lock() {
        let top = std::env::temp_dir().join(format!("sgd-n5-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(top.join("real")).unwrap();
        #[cfg(windows)]
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(top.join("jn"))
            .arg(top.join("real"))
            .stdout(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(top.join("real"), top.join("jn")).is_ok();
        assert!(made, "a link for the test");
        let phantom = |path: &Path| {
            let through_link = path.components().any(|c| c.as_os_str() == "jn");
            if through_link {
                Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists))
            } else {
                std::fs::OpenOptions::new().write(true).create_new(true).open(path)
            }
        };
        // the system's answer is wrong: the file is made through the resolved path
        let file =
            create_lock_with(&top.join("jn").join("HEAD.lock"), phantom).expect("made through the resolved path");
        drop(file);
        assert!(top.join("real").join("HEAD.lock").exists());
        // now it is there: the same answer is believed
        let held = create_lock_with(&top.join("jn").join("HEAD.lock"), phantom).expect_err("held");
        assert_eq!(held.kind(), std::io::ErrorKind::AlreadyExists);
        // and when even the resolved path says so for a file that is not there, it is no lock held
        let never = |_: &Path| Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
        let odd = create_lock_with(&top.join("jn").join("other.lock"), never).expect_err("refused");
        assert_ne!(odd.kind(), std::io::ErrorKind::AlreadyExists, "{odd}");
        #[cfg(windows)]
        let _ = std::fs::remove_dir(top.join("jn"));
        #[cfg(unix)]
        let _ = std::fs::remove_file(top.join("jn"));
        let _ = std::fs::remove_dir_all(&top);
    }
}
