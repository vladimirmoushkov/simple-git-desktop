//! The files of the reflogs that a deleted or a renamed branch leaves or takes along.

use crate::process::git_error;
use anyhow::Result;
use git2::Repository;
use std::path::{Path, PathBuf};

/// The file of the reflog of `full_name`, a reference all worktrees share.
pub(crate) fn log_file(common: &Path, full_name: &str) -> PathBuf {
    common.join("logs").join(full_name)
}

/// Makes the reflog of `full_name` where there is none, whatever `core.logAllRefUpdates` says.
pub(crate) fn ensure_log(common: &Path, full_name: &str) {
    let log = log_file(common, full_name);
    if let Some(folder) = log.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    if !log.exists() {
        let _ = std::fs::write(&log, b"");
    }
}

pub(crate) fn remove_log(repo: &Repository, full_name: &str) {
    let log = log_file(repo.commondir(), full_name);
    let _ = std::fs::remove_file(&log);
    // empty parent folders below logs/refs/heads
    let stop = repo.commondir().join("logs").join("refs").join("heads");
    let mut at = log.parent().map(Path::to_path_buf);
    while let Some(folder) = at {
        if folder == stop || !folder.starts_with(&stop) || std::fs::remove_dir(&folder).is_err() {
            break;
        }
        at = folder.parent().map(Path::to_path_buf);
    }
}

/// A reflog written to a file of its own before any ref changes, and moved into place when its ref exists. Dropped
/// normally it removes itself; after a failure that left it as the only copy of a reflog, `keep` leaves it, and a
/// process that dies leaves it too.
pub(crate) struct StagedLog {
    pub path: PathBuf,
    pub keep: bool,
}

impl Drop for StagedLog {
    fn drop(&mut self) {
        if !self.keep && !std::thread::panicking() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl StagedLog {
    pub fn write(common: &Path, text: &[u8]) -> Result<StagedLog> {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let folder = common.join("logs");
        let path = folder.join(format!(
            "sgd-reflog-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let io =
            |e: std::io::Error| git_error(format!("fatal: cannot write the reflog: {e}; nothing was changed"), 128);
        super::failpoint("rename:stage-log").map_err(io)?;
        std::fs::create_dir_all(&folder).map_err(io)?;
        std::fs::write(&path, text).map_err(io)?;
        Ok(StagedLog { path, keep: false })
    }

    /// Moves it to `final_path`, replacing what is there.
    pub fn install(&mut self, final_path: &Path) -> std::io::Result<()> {
        super::failpoint("rename:install-log")?;
        if let Some(parent) = final_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        super::index_txn::rename_with_retry(&self.path, final_path, std::time::Duration::from_millis(300))
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        self.keep = true; // it is the reflog now, and no longer ours to remove
        Ok(())
    }
}
