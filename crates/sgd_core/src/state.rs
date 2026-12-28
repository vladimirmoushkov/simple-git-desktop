//! Per-instance state of the write side: the write locks (`GitRepository._writes`, `_writeWaiters`, `_writeHolders`
//! and `InWriteLockAsync` from `GitRepository.cs`) and the caches of `GitRepository.Unpushed.cs` and
//! `GitRepository.Settings.cs`.

use crate::Git;
use crate::cancel::{Cancel, Cancelled};
use crate::model::{ConfiguredAuthor, RepositoryLocation, RepositoryStamp, UnpushedCommits};
use crate::object_id::Format;
use crate::write_guard::WriteKind;
use anyhow::Result;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

/// A binary semaphore (C#: `SemaphoreSlim(1, 1)`).
#[derive(Default)]
struct Gate {
    busy: Mutex<bool>,
    free: Condvar,
}

impl Gate {
    fn is_busy(&self) -> bool {
        *self.busy.lock().unwrap()
    }

    /// Waits for the gate; a cancelled token ends the wait (C#: `SemaphoreSlim.WaitAsync(token)`, which also throws
    /// for a token that is cancelled already).
    fn acquire(self: &Arc<Self>, cancel: &Cancel) -> Result<(), Cancelled> {
        cancel.check()?;
        let gate = self.clone();
        let _wake = cancel.on_cancel(move || {
            // Taking the lock first means a waiter between its check and its wait cannot miss the wake-up.
            drop(gate.busy.lock().unwrap());
            gate.free.notify_all();
        });
        let mut busy = self.busy.lock().unwrap();
        while *busy {
            cancel.check()?;
            busy = self.free.wait(busy).unwrap();
        }
        cancel.check()?;
        *busy = true;
        Ok(())
    }

    fn release(&self) {
        *self.busy.lock().unwrap() = false;
        self.free.notify_all();
    }
}

/// Releases the gate and clears the holder when the write ends, however it ends.
struct Held<'a> {
    state: &'a State,
    key: String,
    gate: Arc<Gate>,
    holder: bool,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if self.holder {
            self.state.holders.lock().unwrap().remove(&self.key);
        }
        self.gate.release();
    }
}

/// The answer of `list_unpushed_commits` with the stamp and limit it was read for.
type UnpushedEntry = (RepositoryStamp, usize, Arc<UnpushedCommits>);

/// What a repository's own configuration says of how it is kept.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Formats {
    pub ids: Format,
    /// The references are in a reftable (or in something this version does not know), not in files.
    pub tables: bool,
}

#[derive(Default)]
pub(crate) struct State {
    gates: Mutex<HashMap<String, Arc<Gate>>>,
    waiters: Mutex<HashMap<String, usize>>,
    holders: Mutex<HashMap<String, String>>,
    /// The checkouts for which an operation gets large files and is not done yet.
    getting: Mutex<Vec<Getting>>,
    pub(crate) unpushed: Mutex<HashMap<String, UnpushedEntry>>,
    pub(crate) authors: Mutex<HashMap<String, (i64, i64, ConfiguredAuthor)>>,
    /// The gitlinks of the last indexes read (`GitRepository.Submodules.cs`).
    pub(crate) gitlinks: crate::submodules::GitlinkCache,
    /// The formats of the Git folders `Git::open` found (`Git::format_at`).
    formats: Mutex<HashMap<PathBuf, Formats>>,
    /// What was last found in the place of recorded objects, by common folder (`write_guard`).
    pub(crate) substituted: Mutex<HashMap<PathBuf, crate::write_guard::Substituted>>,
    /// Where Git's file monitor can run (`GitRepository.SpeedUp.cs`; tests replace it), and the build features of the
    /// selected Git once they were read.
    pub(crate) speed_up: crate::speed_up::SpeedUpState,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("State")
    }
}

/// An operation that has let the write lock go to download what it needs, and begins again after that.
struct Getting {
    git_directory: PathBuf,
    worktree: Option<PathBuf>,
    write: WriteKind,
}

/// The operation is over, however it ended.
struct Got<'a> {
    state: &'a State,
    git_directory: PathBuf,
}

impl Drop for Got<'_> {
    fn drop(&mut self) {
        let mut getting = self.state.getting.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        getting.retain(|one| one.git_directory != self.git_directory);
    }
}

/// One folder has one such name, however it was written.
fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn still_getting(other: &Getting, place: &str) -> anyhow::Error {
    crate::process::git_error(
        format!(
            "Large files (Git LFS) are still being downloaded in {place}, to {}. Wait until that is done or cancel it, and try \
             again. Nothing was changed.",
            other.write.name()
        ),
        1,
    )
}

/// Whether an operation puts its result on the branch that the person is on. It may have looked at that branch before the
/// download of large files, and another window or a terminal can go to another one meanwhile. (A pull says this itself: its
/// fetch is done by then. `network_pull::refuse_moved`)
fn writes_to_the_branch(write: WriteKind) -> bool {
    matches!(
        write,
        WriteKind::Merge
            | WriteKind::CherryPick
            | WriteKind::ContinueCherryPick
            | WriteKind::SkipCherryPick
            | WriteKind::AbortCherryPick
            | WriteKind::AbortMerge
    )
}

/// Where HEAD is: on a branch, whatever its commit, or at a commit without one.
#[derive(PartialEq, Eq)]
enum On {
    Branch(Vec<u8>),
    Commit(git2::Oid),
}

impl On {
    fn read(git_directory: &Path) -> Result<On, git2::Error> {
        let head = git2::Repository::open(git_directory)?;
        let head = head.find_reference("HEAD")?;
        match head.symbolic_target_bytes() {
            Some(name) => Ok(On::Branch(name.to_vec())),
            None => head.target().map(On::Commit).ok_or_else(|| git2::Error::from_str("HEAD names nothing")),
        }
    }
}

impl std::fmt::Display for On {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            On::Branch(name) => {
                let name = name.strip_prefix(b"refs/heads/").unwrap_or(name);
                match std::str::from_utf8(name) {
                    Ok(name) => write!(f, "'{name}'"),
                    Err(_) => write!(f, "'{}'", name.escape_ascii()),
                }
            }
            On::Commit(id) => write!(f, "commit {:.7} without a branch", id.to_string()),
        }
    }
}

/// Before an operation begins again after a download.
fn refuse_another_branch(git_directory: &Path, before: &On, write: WriteKind) -> Result<()> {
    let now = On::read(git_directory).map_err(|error| crate::native_write::fatal(&error))?;
    if now == *before {
        return Ok(());
    }
    Err(crate::process::git_error(
        format!(
            "You are on {now} now, not on {before} as when Simple Git Desktop began to {}. That changed while large files (Git \
             LFS) were downloaded. Nothing was changed. Go back and try again.",
            write.name()
        ),
        1,
    ))
}

/// Keys compare ignoring case on Windows, as the C# dictionaries do (`OperatingSystem.IsWindows()`).
fn key_of(text: &str) -> String {
    if cfg!(windows) { text.to_lowercase() } else { text.to_string() }
}

impl Git {
    /// Keeps what `Git::open` read, so that the reads of an index need not ask again.
    pub(crate) fn remember_formats(&self, git_directory: &Path, kept: Formats) {
        let mut formats = self.inner.state.formats.lock().unwrap();
        if formats.len() >= 256 {
            formats.clear();
        }
        formats.insert(git_directory.to_path_buf(), kept);
    }

    /// The formats of a repository that was opened before; no file is read.
    pub(crate) fn known_formats(&self, git_directory: &Path) -> Option<Formats> {
        self.inner.state.formats.lock().unwrap().get(git_directory).copied()
    }

    pub(crate) fn forget_format(&self, git_directory: &Path) {
        self.inner.state.formats.lock().unwrap().remove(git_directory);
    }

    fn formats_at(&self, git_directory: &Path) -> Option<Formats> {
        self.known_formats(git_directory).or_else(|| {
            let own = crate::object_id::own_extensions(git_directory);
            let kept =
                Formats { ids: Format::named_in(&own).ok()?, tables: crate::ref_store::tables_named_in(&own).ok()? };
            self.remember_formats(git_directory, kept);
            Some(kept)
        })
    }

    /// The object format of the repository with this Git folder. None when its configuration cannot be read or names
    /// one that is not known.
    pub(crate) fn format_at(&self, git_directory: &Path) -> Option<Format> {
        self.formats_at(git_directory).map(|kept| kept.ids)
    }

    /// Both formats, for a write: not known is an error.
    pub(crate) fn formats_for(&self, location: &RepositoryLocation) -> Result<Formats> {
        self.formats_at(&location.git_directory).ok_or_else(|| {
            crate::process::git_error(
                "fatal: the repository's object format could not be read; nothing was changed",
                128,
            )
        })
    }

    /// As [`Git::format_at`], for a write: not known is an error.
    pub(crate) fn format_for(&self, location: &RepositoryLocation) -> Result<Format> {
        self.formats_for(location).map(|kept| kept.ids)
    }

    /// Runs `action` while holding the repository's write lock (C#: `InWriteLockAsync`). One write at a time per
    /// repository (keyed by its common directory); writers wait in turn.
    ///
    /// Long-lived readers keep pack files and Git directories open; Windows cannot delete or move open files, so a
    /// write (and the automatic maintenance it may start) never runs alongside them: the readers are released first.
    ///
    /// `write` says what is written: a repository whose format it is not proven for is refused (see `write_guard`).
    ///
    /// `holder` names a long write (C#: `SpeedUpWrite`) so `writes_waiting_behind` can count the writes queued
    /// behind it.
    ///
    /// `cancel` ends only the wait for the lock (C#: the `token` of `InWriteLockAsync`); once the write runs, it runs
    /// to completion (the actions that can be cancelled check the token themselves).
    pub(crate) fn in_write_lock<T>(
        &self,
        location: &RepositoryLocation,
        write: WriteKind,
        cancel: &Cancel,
        holder: Option<&str>,
        action: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        self.in_write_lock_with_progress(location, write, cancel, None, holder, action)
    }

    /// As `in_write_lock`; with `progress`, "Waiting" is reported first when another write holds the lock (C#:
    /// `GitProgress.Waiting`).
    pub(crate) fn in_write_lock_with_progress<T>(
        &self,
        location: &RepositoryLocation,
        write: WriteKind,
        cancel: &Cancel,
        progress: Option<&dyn Fn(crate::progress::Progress)>,
        holder: Option<&str>,
        action: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let state = &self.inner.state;
        let key = key_of(&location.common_directory.to_string_lossy());
        let gate = state.gates.lock().unwrap().entry(key.clone()).or_default().clone();
        // (what is refused does not wait first; with nothing to wait for, the check under the lock is this one)
        if gate.is_busy() {
            self.check_write(location, write).map_err(|error| crate::held_file::told(location, error))?;
        }
        if let Some(progress) = progress
            && gate.is_busy()
        {
            progress(crate::progress::Progress::phase(crate::progress::Progress::WAITING, true));
        }
        *state.waiters.lock().unwrap().entry(key.clone()).or_insert(0) += 1;
        let acquired = gate.acquire(cancel);
        if let Some(count) = state.waiters.lock().unwrap().get_mut(&key) {
            *count = count.saturating_sub(1);
        }
        acquired?;
        if let Some(holder) = holder {
            state.holders.lock().unwrap().insert(key.clone(), holder.to_string());
        }
        let _held = Held { state, key, gate, holder: holder.is_some() };
        let write = || {
            let _wait = crate::held_file::before_a_write(location);
            self.check_write_again(location, write)?;
            self.release_readers(location);
            let _flushes = crate::native_write::flush::enter();
            let _sharing = crate::native_write::sharing::enter();
            action().map_err(|error| {
                let error = crate::errors::match_limit_in(write.name(), error);
                crate::partial_clone::told(location, write, error)
            })
        };
        write().map_err(|error| crate::held_file::told(location, error))
    }

    /// The same for an operation that writes files and may first need large files from a server ([`crate::lfs::bring`]): it runs
    /// again from its start when they are here. The lock is free during the download: staging, a commit, a fetch go on, and the
    /// next run looks at everything anew. One that writes to the branch does not go on when HEAD is on another branch by then
    /// ([`writes_to_the_branch`]). Another operation of this kind in the same checkout is refused meanwhile, and so is
    /// taking the checkout away ([`Git::refuse_while_getting`]).
    pub(crate) fn in_write_lock_with_large_files<T>(
        &self,
        location: &RepositoryLocation,
        write: WriteKind,
        cancel: &Cancel,
        progress: Option<&dyn Fn(crate::progress::Progress)>,
        mut action: impl FnMut(crate::lfs::bring::Round<'_>) -> Result<T>,
    ) -> Result<T> {
        let state = &self.inner.state;
        // (a new worktree is no part of this checkout)
        let is_of_this_checkout = write != WriteKind::AddWorktree;
        let mut own = None;
        let mut on: Option<On> = None;
        crate::lfs::bring::rounds(self, location, progress, cancel, |round| {
            let done = self.in_write_lock_with_progress(location, write, cancel, progress, None, || {
                let key = real(&location.git_directory);
                if is_of_this_checkout && own.is_none() {
                    let getting = state.getting.lock().unwrap();
                    if let Some(other) = getting.iter().find(|other| other.git_directory == key) {
                        return Err(still_getting(other, "this checkout"));
                    }
                }
                if let Some(before) = &on {
                    refuse_another_branch(&location.git_directory, before, write)?;
                }
                let done = action(round);
                // (both before the lock is free: the next one that gets it goes by the mark)
                if !done.as_ref().is_err_and(crate::lfs::bring::ends_with_a_list) {
                    own.take();
                } else if is_of_this_checkout && own.is_none() {
                    let worktree = location.worktree_path.clone();
                    state.getting.lock().unwrap().push(Getting { git_directory: key.clone(), worktree, write });
                    own = Some(Got { state, git_directory: key });
                    if writes_to_the_branch(write) {
                        on = Some(
                            On::read(&location.git_directory).map_err(|error| crate::native_write::fatal(&error))?,
                        );
                    }
                }
                done
            });
            // (for a test: what waited for the lock runs here)
            let _ = crate::native_write::failpoint("lfs:lock-free");
            done
        })
    }

    /// Before the worktree at `path` is removed or moved, under the write lock.
    pub(crate) fn refuse_while_getting(&self, path: &Path) -> Result<()> {
        let path = real(path);
        let getting = self.inner.state.getting.lock().unwrap();
        match getting.iter().find(|other| other.worktree.as_deref().is_some_and(|worktree| real(worktree) == path)) {
            Some(other) => Err(still_getting(other, "that worktree")),
            None => Ok(()),
        }
    }

    /// True while a write holds the repository's write lock (for tests and diagnostics).
    pub fn write_in_progress(&self, location: &RepositoryLocation) -> bool {
        let key = key_of(&location.common_directory.to_string_lossy());
        self.inner.state.gates.lock().unwrap().get(&key).is_some_and(|gate| gate.is_busy())
    }

    /// How many writes to `location` (a commit, a stage...) wait for its write lock while a write started as `holder`
    /// (for example the speed-up) holds it; 0 when that write does not hold it. C#: `WritesWaitingBehind`.
    pub fn writes_waiting_behind(&self, location: &RepositoryLocation, holder: &str) -> usize {
        let key = key_of(&location.common_directory.to_string_lossy());
        let state = &self.inner.state;
        if state.holders.lock().unwrap().get(&key).is_some_and(|current| current == holder) {
            state.waiters.lock().unwrap().get(&key).copied().unwrap_or(0)
        } else {
            0
        }
    }

    /// C#: `ReleaseReaders`: stops the helper processes and closes the cached handles of the repository.
    pub(crate) fn release_readers(&self, location: &RepositoryLocation) {
        self.close_repository(location);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn location(name: &str) -> RepositoryLocation {
        let folder = std::env::temp_dir().join(format!("simplegit-no-such-repository-{name}"));
        RepositoryLocation {
            common_directory: folder.join(".git"),
            git_directory: folder.join(".git"),
            worktree_path: Some(folder),
            is_bare: false,
        }
    }

    fn git() -> Git {
        // The write lock starts no process.
        Git::native(Vec::new())
    }

    #[test]
    fn writes_to_one_repository_run_one_at_a_time_in_turn() {
        let git = git();
        let place = location("serial");
        let (started, first_started) = mpsc::channel();
        let (release, first_release) = mpsc::channel::<()>();
        let first_release = Mutex::new(first_release);
        let order = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                git.in_write_lock(&place, WriteKind::Commit, &Cancel::new(), Some("holder"), || {
                    started.send(()).unwrap();
                    first_release.lock().unwrap().recv().unwrap();
                    order.lock().unwrap().push("first");
                    Ok(())
                })
                .unwrap();
            });
            first_started.recv().unwrap();
            assert!(git.write_in_progress(&place));
            let second = scope.spawn(|| {
                git.in_write_lock(&place, WriteKind::Commit, &Cancel::new(), None, || {
                    order.lock().unwrap().push("second");
                    Ok(())
                })
                .unwrap();
            });
            // The second write is counted as waiting only behind the write that holds the lock under that name.
            let started = std::time::Instant::now();
            while git.writes_waiting_behind(&place, "holder") != 1 {
                assert!(started.elapsed() < Duration::from_secs(10), "the second write never queued");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(git.writes_waiting_behind(&place, "someone else"), 0);
            assert!(order.lock().unwrap().is_empty());
            release.send(()).unwrap();
            second.join().unwrap();
        });
        assert_eq!(*order.lock().unwrap(), ["first", "second"]);
        assert!(!git.write_in_progress(&place));
        assert_eq!(git.writes_waiting_behind(&place, "holder"), 0);
    }

    #[test]
    fn another_repository_is_not_held_up_and_a_failed_write_releases_the_lock() {
        let git = git();
        let (one, two) = (location("one"), location("two"));
        let failed: Result<()> = git.in_write_lock(&one, WriteKind::Commit, &Cancel::new(), Some("holder"), || {
            // A different repository's write runs inside this one.
            git.in_write_lock(&two, WriteKind::Commit, &Cancel::new(), None, || Ok(()))?;
            Err(anyhow::anyhow!("failed"))
        });
        assert!(failed.is_err());
        assert!(!git.write_in_progress(&one));
        assert_eq!(git.in_write_lock(&one, WriteKind::Commit, &Cancel::new(), None, || Ok(7)).unwrap(), 7);
    }

    #[test]
    fn cancelling_ends_the_wait_for_the_write_lock_and_leaves_the_holder_alone() {
        let git = git();
        let place = location("cancelled-wait");
        let (started, first_started) = mpsc::channel();
        let (release, first_release) = mpsc::channel::<()>();
        let first_release = Mutex::new(first_release);
        let waiting = Cancel::new();
        let ran = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let holder = scope.spawn(|| {
                git.in_write_lock(&place, WriteKind::Commit, &Cancel::new(), Some("holder"), || {
                    started.send(()).unwrap();
                    first_release.lock().unwrap().recv().unwrap();
                    Ok(())
                })
            });
            first_started.recv().unwrap();
            let waiter = scope.spawn(|| {
                git.in_write_lock(&place, WriteKind::Commit, &waiting, None, || {
                    ran.store(true, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                })
            });
            let began = std::time::Instant::now();
            while git.writes_waiting_behind(&place, "holder") != 1 {
                assert!(began.elapsed() < Duration::from_secs(10), "the second write never queued");
                std::thread::sleep(Duration::from_millis(5));
            }
            waiting.cancel();
            let error = waiter.join().unwrap().unwrap_err();
            assert!(crate::is_cancelled(&error), "{error}");
            assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
            // The cancelled write is no longer counted, and the holder still holds the lock.
            assert_eq!(git.writes_waiting_behind(&place, "holder"), 0);
            assert!(git.write_in_progress(&place));
            release.send(()).unwrap();
            holder.join().unwrap().unwrap();
        });
        assert!(!git.write_in_progress(&place));
        // The lock still works afterwards, and a token that is cancelled already never starts the write.
        assert_eq!(git.in_write_lock(&place, WriteKind::Commit, &Cancel::new(), None, || Ok(3)).unwrap(), 3);
        assert!(git.in_write_lock(&place, WriteKind::Commit, &waiting, None, || Ok(4)).is_err());
    }
}
