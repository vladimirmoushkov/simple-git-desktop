//! The startup read. The C# app starts the first status read on a thread before its UI is up
//! (`Workspace/Workflow/StartupRead.cs`); `start_read` does the same: `find` + `open` + `status` (and the Git version
//! the in-process History needs) on a thread of its own, and the app takes the result when its first frame is ready.

use crate::Git;
use crate::model::*;
use anyhow::Result;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// What the startup read found. `git` carries the warmed-up caches (libgit2 handle, route timings, version): keep
/// using it for every later read.
pub struct StartupResult {
    pub git: Git,
    pub location: RepositoryLocation,
    pub status: RepositoryStatus,
    pub find_ms: f64,
    pub open_ms: f64,
    pub status_ms: f64,
}

enum State {
    Running,
    Ready(Box<Result<StartupResult>>),
    Taken,
}

type Slot = (Mutex<State>, Condvar);

/// A read running on its own thread. Cloning shares it.
#[derive(Clone)]
pub struct StartupRead {
    slot: Arc<Slot>,
    pub started: Instant,
}

/// Starts `find` + `open` + `status` for `path` on a new thread and returns at once.
pub fn start_read(path: PathBuf) -> StartupRead {
    let slot: Arc<Slot> = Arc::new((Mutex::new(State::Running), Condvar::new()));
    let started = Instant::now();
    let worker = slot.clone();
    std::thread::Builder::new()
        .name("sgd-startup-read".into())
        .spawn(move || {
            let result = read(path);
            *worker.0.lock().unwrap() = State::Ready(Box::new(result));
            worker.1.notify_all();
        })
        .expect("start the startup read");
    StartupRead { slot, started }
}

fn read(path: PathBuf) -> Result<StartupResult> {
    let t = Instant::now();
    let git = Git::find()?;
    let find_ms = ms(t);
    // The version (one process) is needed by the first in-process History read. It runs beside open and status and
    // is not waited for: a History read that comes first waits for the same process, never starts a second one.
    {
        let git = git.clone();
        std::thread::spawn(move || {
            let _ = git.version();
        });
    }
    let t = Instant::now();
    let location = git.open(&path)?;
    let open_ms = ms(t);
    let t = Instant::now();
    let status = git.status(&location)?;
    let status_ms = ms(t);
    Ok(StartupResult { git, location, status, find_ms, open_ms, status_ms })
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

impl StartupRead {
    /// True once the result (or the error) is there and not yet taken.
    pub fn is_ready(&self) -> bool {
        matches!(*self.slot.0.lock().unwrap(), State::Ready(_))
    }

    fn take(state: &mut State) -> Option<Result<StartupResult>> {
        match std::mem::replace(state, State::Taken) {
            State::Ready(result) => Some(*result),
            State::Running => {
                *state = State::Running;
                None
            }
            State::Taken => None,
        }
    }

    /// Takes the result if it is ready, without waiting. None when still running, and after it was taken.
    pub fn try_take(&self) -> Option<Result<StartupResult>> {
        Self::take(&mut self.slot.0.lock().unwrap())
    }

    /// Waits up to `timeout` for the result and takes it.
    pub fn wait_timeout(&self, timeout: Duration) -> Option<Result<StartupResult>> {
        let guard = self.slot.0.lock().unwrap();
        let (mut guard, _) =
            self.slot.1.wait_timeout_while(guard, timeout, |state| matches!(state, State::Running)).unwrap();
        Self::take(&mut guard)
    }

    /// Waits for the result and takes it. None only if it was already taken.
    pub fn wait(&self) -> Option<Result<StartupResult>> {
        let guard = self.slot.0.lock().unwrap();
        let mut guard = self.slot.1.wait_while(guard, |state| matches!(state, State::Running)).unwrap();
        Self::take(&mut guard)
    }
}
