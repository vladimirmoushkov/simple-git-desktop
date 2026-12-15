//! Port of `Workflow/StartupRead.cs`.
//!
//! The first checkout's open and status read, started from `main` before the UI framework initializes, so the Git work
//! overlaps platform setup and the first layout instead of following them. It reads exactly what
//! `WorkspaceController::open` reads first (Git discovery, the repository location, the status); the controller adopts
//! it once, for the same path, and otherwise ignores it. Nothing here touches the UI.
//!
//! Deviations: the read itself is Core's (`sgd_core::start_read`, a thread of its own), which finds Git with Core's
//! discovery rather than the saved setting, and the controller adopts its Git client. Without a path nothing is read
//! (the C# fallback to the first existing recent entry needs the settings before the window; the shell opens it later).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use sgd_core::StartupResult;

use crate::settings::PathKeys;

/// C#: `StartupRead`.
pub struct StartupRead {
    read: sgd_core::StartupRead,
    target: PathBuf,
    taken: AtomicBool,
}

impl StartupRead {
    /// Starts the read on a thread of its own, on the app's Git (the one the controller keeps, so the session adopts
    /// the same instance). `path` is the checkout given on the command line.
    pub fn start(path: &Path, git: sgd_core::Git) -> StartupRead {
        let target = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        StartupRead { read: sgd_core::start_read(target.clone(), git), target, taken: AtomicBool::new(false) }
    }

    /// The full path of the checkout read at startup.
    pub fn target(&self) -> &Path {
        &self.target
    }

    /// The read finished (for the bench's phases).
    pub fn is_ready(&self) -> bool {
        self.read.is_ready()
    }

    /// The startup read for `full_path`, once: a later open of the same path (a refresh, a reopen) reads again. None
    /// when it was taken already or the path differs. Blocks until the read finishes: call it on a worker. A failure
    /// is the failure the open itself would have met: the caller reports it as such.
    pub fn take(&self, full_path: &Path) -> Option<Result<StartupResult>> {
        if self.taken.swap(true, Ordering::SeqCst) {
            return None;
        }
        let same = PathKeys::same(Some(&self.target.to_string_lossy()), Some(&full_path.to_string_lossy()));
        if !same {
            return None;
        }
        self.read.wait()
    }
}
