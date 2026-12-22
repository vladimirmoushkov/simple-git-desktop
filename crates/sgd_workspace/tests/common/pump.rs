//! The parts of the test harness that start no Git program (a folder cleanup and the pumps of GPUI's test dispatcher),
//! in a file of their own so that `sgd_app`'s self-checks can include them without the Git side of the harness.

use std::path::Path;
use std::time::{Duration, Instant};

use gpui::TestAppContext;

/// Deletes a folder, clearing read-only attributes first (Git's object files are read-only on Windows); retries
/// while another process holds a file.
pub fn try_delete(path: &Path) {
    for _ in 0..5 {
        if !path.exists() {
            return;
        }
        clear_read_only(path);
        if std::fs::remove_dir_all(path).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn clear_read_only(path: &Path) {
    let Ok(entries) = std::fs::read_dir(path) else { return };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            clear_read_only(&entry.path());
        } else if let Ok(metadata) = entry.metadata() {
            let mut permissions = metadata.permissions();
            if permissions.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = std::fs::set_permissions(entry.path(), permissions);
            }
        }
    }
}

/// Runs the app's tasks (and its timers, 50 ms of test time per round) until `done` holds; false after 30 s of real
/// time (C#: `PumpedDispatcher.Pump`, `ChangesHarness.WaitAsync`).
pub fn pump(cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) -> bool {
    let started = Instant::now();
    loop {
        cx.run_until_parked();
        if done(cx) {
            return true;
        }
        if started.elapsed() > Duration::from_secs(30) {
            return false;
        }
        cx.executor().advance_clock(Duration::from_millis(50));
        // Watches start on threads of their own.
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Runs the app's tasks and `milliseconds` of its timers (C#: `PumpedDispatcher.Drain`).
pub fn drain(cx: &mut TestAppContext, milliseconds: u64) {
    for _ in 0..milliseconds.div_ceil(10) {
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(10));
    }
    cx.run_until_parked();
}
