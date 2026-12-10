//! The write lock and the plain write runner. Port of `InWriteLockAsync`, `RunMutationAsync`, `RequireWorktree` and
//! the write bookkeeping in `GitRepository.cs`.
//!
//! Writes to one repository (one common directory) run one at a time; each waits for the others, and a waiting write
//! can be cancelled. Long-lived readers keep pack files and Git directories open and Windows cannot delete or move open
//! files, so a write (and the automatic maintenance it may start) never runs alongside them.

use crate::Git;
use crate::cancel::{Cancel, Cancelled};
use crate::model::RepositoryLocation;
use crate::process::{RunOptions, git_error};
use crate::progress::Progress;
use crate::transport::GitAuthentication;
use anyhow::Result;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

/// The per-repository gates, waiter counts and holders (C#: `_writes`, `_writeWaiters`, `_writeHolders`).
#[derive(Debug, Default)]
pub(crate) struct WriteLocks {
    gates: Mutex<HashMap<String, Arc<Gate>>>,
    waiters: Mutex<HashMap<String, usize>>,
    holders: Mutex<HashMap<String, String>>,
}

#[derive(Debug, Default)]
struct Gate {
    busy: Mutex<bool>,
    free: Condvar,
}

impl Gate {
    fn is_busy(&self) -> bool {
        *self.busy.lock().unwrap()
    }

    /// Waits for the gate; a cancellation while waiting is an error (C#: `SemaphoreSlim.WaitAsync(token)`).
    fn acquire(self: &Arc<Gate>, cancel: Option<&Cancel>) -> Result<()> {
        // Cancelling wakes the waiter; the lock is taken first so the wake-up cannot slip between its check and its wait.
        let _wake = cancel.map(|cancel| {
            let gate = self.clone();
            cancel.register(move || {
                let _busy = gate.busy.lock().unwrap();
                gate.free.notify_all();
            })
        });
        let mut busy = self.busy.lock().unwrap();
        loop {
            if cancel.is_some_and(Cancel::is_cancelled) {
                return Err(anyhow::Error::new(Cancelled));
            }
            if !*busy {
                *busy = true;
                return Ok(());
            }
            busy = self.free.wait(busy).unwrap();
        }
    }

    fn release(&self) {
        *self.busy.lock().unwrap() = false;
        self.free.notify_one();
    }
}

/// Releases the gate and the holder entry when the write ends, also when it panics.
struct Held<'a> {
    locks: &'a WriteLocks,
    key: String,
    gate: Arc<Gate>,
    holder: bool,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if self.holder {
            self.locks.holders.lock().unwrap().remove(&self.key);
        }
        self.gate.release();
    }
}

impl WriteLocks {
    /// Repository paths are case-insensitive on Windows.
    fn key(location: &RepositoryLocation) -> String {
        let key = location.common_directory.to_string_lossy().into_owned();
        if cfg!(windows) { key.to_lowercase() } else { key }
    }

    fn change_waiters(&self, key: &str, by: isize) {
        let mut waiters = self.waiters.lock().unwrap();
        let count = waiters.entry(key.to_string()).or_insert(0);
        *count = count.saturating_add_signed(by);
    }
}

impl Git {
    /// Runs `action` while holding the repository's write lock (C#: `InWriteLockAsync`). `cancel` applies only while
    /// waiting for the lock. With `progress`, "Waiting" is reported when another write holds it. `holder` names a
    /// write (such as the speed-up write) that `writes_waiting_behind` can ask about.
    pub(crate) fn in_write_lock<T>(
        &self,
        location: &RepositoryLocation,
        cancel: Option<&Cancel>,
        progress: Option<&dyn Fn(Progress)>,
        holder: Option<&str>,
        action: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let locks = &self.inner.writes;
        let key = WriteLocks::key(location);
        let gate = locks.gates.lock().unwrap().entry(key.clone()).or_default().clone();
        if let Some(progress) = progress
            && gate.is_busy()
        {
            progress(Progress::phase(Progress::WAITING, true));
        }
        locks.change_waiters(&key, 1);
        let acquired = gate.acquire(cancel);
        locks.change_waiters(&key, -1);
        acquired?;
        let _held = Held { locks, key: key.clone(), gate, holder: holder.is_some() };
        if let Some(holder) = holder {
            locks.holders.lock().unwrap().insert(key, holder.to_string());
        }
        // Long-lived readers keep pack files and Git directories open; Windows cannot delete or move open files.
        self.close_repository(location);
        action()
    }

    /// How many writes to `location` (a commit, a stage, ...) wait for its write lock while a write started as
    /// `holder` holds it; 0 when that write does not hold it (C#: `WritesWaitingBehind`).
    pub fn writes_waiting_behind(&self, location: &RepositoryLocation, holder: &str) -> usize {
        let locks = &self.inner.writes;
        let key = WriteLocks::key(location);
        if locks.holders.lock().unwrap().get(&key).is_some_and(|current| current == holder) {
            locks.waiters.lock().unwrap().get(&key).copied().unwrap_or(0)
        } else {
            0
        }
    }

    /// The checkout of a repository that has one (C#: `RequireWorktree`).
    pub(crate) fn require_worktree(location: &RepositoryLocation) -> Result<PathBuf> {
        location.worktree_path.clone().ok_or_else(|| git_error("Select a working checkout.", -1))
    }

    /// Runs a write and requires success (C#: `RunMutationAsync`). With an authentication profile the command goes
    /// through the transport runner.
    pub(crate) fn run_mutation(&self, directory: &Path, args: &[String], mutation: &Mutation) -> Result<()> {
        let result = match mutation.authentication {
            Some(authentication) => self.run_transport(
                directory,
                args,
                mutation.cancel,
                Some(authentication),
                false,
                mutation.literal,
                mutation.input.clone(),
            )?,
            None => {
                let options = RunOptions {
                    writes: true,
                    literal_paths: mutation.literal,
                    interactive: mutation.interactive,
                    input: mutation.input.clone(),
                    cancel: mutation.cancel.cloned(),
                    ..Default::default()
                };
                self.run_with(directory, args, &options)?
            }
        };
        result.ensure_success(&[])
    }

    /// `run_mutation` of arguments given as text, in a checkout, without options.
    pub(crate) fn run_plain_mutation(&self, directory: &Path, args: &[&str]) -> Result<()> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
        self.run_mutation(directory, &args, &Mutation::default())
    }
}

/// The optional parameters of `run_mutation`.
#[derive(Default)]
pub(crate) struct Mutation<'a> {
    pub literal: bool,
    pub interactive: bool,
    pub input: Option<Vec<u8>>,
    pub cancel: Option<&'a Cancel>,
    pub authentication: Option<&'a GitAuthentication>,
}
