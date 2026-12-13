//! Long operations with progress and phase-aware cancellation. Port of the shared parts of
//! `GitRepository.Operations.cs`: `RunTrackedAsync` and `LockResidue`.
//!
//! Transfers (fetch, pull, push, clone) can be cancelled while data is moving; once Git updates local state
//! (references, the index, the working tree) the operation runs to completion and `Progress::can_cancel` is false.
//! Local writes can be cancelled only while they wait for another write to the same repository.

use crate::Git;
use crate::cancel::{Cancel, Cancelled};
use crate::model::RepositoryLocation;
use crate::operations::lock_residue;
use crate::process::git_error;
use crate::progress::{Progress, TrackedOperation};
use crate::transport::GitAuthentication;
use anyhow::Result;
use std::path::Path;
use std::time::SystemTime;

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
        extra_environment: &[(String, String)],
    ) -> Result<()> {
        let mut environment = match authentication {
            Some(profile) => profile.command_environment()?.unwrap_or_default(),
            None => Vec::new(),
        };
        // The caller's own variables (a commit identity, for example) win over the profile's.
        environment.extend(extra_environment.iter().cloned());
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
