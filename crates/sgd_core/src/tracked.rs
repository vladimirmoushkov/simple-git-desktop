//! Long operations with progress and phase-aware cancellation. Port of the shared parts of
//! `GitRepository.Operations.cs`: `RunTrackedAsync` and `LockResidue`.
//!
//! Transfers (fetch, pull, push, clone) can be cancelled while data is moving; once Git updates local state
//! (references, the index, the working tree) the operation runs to completion and `Progress::can_cancel` is false.
//! Local writes can be cancelled only while they wait for another write to the same repository.

use crate::Git;
use crate::cancel::{Cancel, Cancelled};
use crate::model::RepositoryLocation;
use crate::process::git_error;
use crate::progress::{Progress, TrackedOperation};
use crate::transport::GitAuthentication;
use anyhow::Result;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

impl Git {
    /// Runs one tracked Git command and requires success (C#: `RunTrackedAsync` of `GitRepository.Operations.cs`).
    /// Progress goes to `progress` on the calling thread. A cancellation that stopped Git is an error for which
    /// `is_cancelled` is true, or a `GitError` that names the lock files Git left when it was stopped.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_tracked_command(
        &self,
        location: &RepositoryLocation,
        directory: &Path,
        args: &[String],
        operation: TrackedOperation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: Option<&Cancel>,
        authentication: Option<&GitAuthentication>,
    ) -> Result<()> {
        let environment = match authentication {
            Some(profile) => profile.command_environment()?.unwrap_or_default(),
            None => Vec::new(),
        };
        let args = match authentication {
            Some(profile) => profile.command_arguments(args),
            None => args.to_vec(),
        };
        let started = SystemTime::now();
        let result = self.process().run_tracked(
            directory,
            &args,
            operation,
            progress,
            cancel,
            operation != TrackedOperation::Local,
            &environment,
        )?;
        let Some(result) = result else {
            let locks = lock_residue(location, started);
            if !locks.is_empty() {
                let names: Vec<String> = locks.iter().map(|path| path.display().to_string()).collect();
                return Err(git_error(
                    format!(
                        "The operation was cancelled, but Git left these lock files: {}. Remove them if no other Git command is running.",
                        names.join(", ")
                    ),
                    -1,
                ));
            }
            return Err(anyhow::Error::new(Cancelled));
        };
        result.ensure_success(&[])
    }
}

/// Lock files created since `since` (what a stopped Git could leave behind). C#: `LockResidue`.
pub(crate) fn lock_residue(location: &RepositoryLocation, since: SystemTime) -> Vec<PathBuf> {
    let limit = since.checked_sub(Duration::from_secs(1)).unwrap_or(since);
    let mut found = Vec::new();
    let mut check = |path: PathBuf| {
        let created =
            std::fs::metadata(&path).ok().filter(|m| m.is_file()).and_then(|m| m.created().or(m.modified()).ok());
        if created.is_some_and(|created| created >= limit) {
            found.push(path);
        }
    };
    let mut roots = vec![location.common_directory.clone()];
    if !crate::native::same_path(&location.common_directory, &location.git_directory) {
        roots.push(location.git_directory.clone());
    }
    for root in roots {
        for name in ["index.lock", "packed-refs.lock", "config.lock", "shallow.lock", "HEAD.lock", "FETCH_HEAD.lock"] {
            check(root.join(name));
        }
        let mut pending = vec![root.join("refs")];
        while let Some(directory) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&directory) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => pending.push(path),
                    Ok(kind) if kind.is_file() && path.extension().is_some_and(|e| e == "lock") => check(path),
                    _ => {}
                }
            }
        }
    }
    found
}
