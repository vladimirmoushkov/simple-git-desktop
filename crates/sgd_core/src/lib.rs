//! Git access for Simple Git Desktop: process runner and read-only queries, ported from `src/SimpleGit.Core`.
//!
//! This is the contract the app is built against. Every function is synchronous and may block (Git processes,
//! libgit2, disk): call it from a background executor, never on the UI thread. Behaviour must match the C# Core
//! (same Git commands, options, environment and parsing) so both apps read the same thing.
//!
//! Two routes read the same data, like the C# app on Windows: the **command route** runs the Git executable
//! (`GitRepository.cs` and friends); the **in-process route** reads with libgit2 where the C# app does (status of
//! a small checkout, the first History commits, the commit's file list), under the same conditions, and falls back
//! to the command route whenever a condition fails. `ReadOptions` forces one route (the `dump` example does).

mod branch_details;
mod cancel;
mod cherry_pick;
mod comparison;
mod conflicts;
mod credentials;
mod helper;
mod history;
mod history_search;
mod index;
mod inventory;
pub mod layout;
mod line_staging;
pub mod locations;
mod model;
mod mutation;
mod native;
mod native_patch;
mod network;
pub mod operations;
mod parse;
mod patchformat;
mod process;
mod process_tree;
mod progress;
mod reads;
mod repository;
mod revisions;
mod settings;
mod source_text;
mod speed_up;
mod stamp;
mod startup;
mod stash;
mod state;
mod submodule_details;
mod submodule_update;
mod submodules;
mod sync_commits;
mod tracked;
mod transport;
mod unpushed;

#[cfg(test)]
mod index_tests;
#[cfg(test)]
mod route_selector_tests;
/// Lets the unit tests share the integration tests' harness, which names this crate `sgd_core`.
#[cfg(test)]
extern crate self as sgd_core;

pub use branch_details::{BranchDetails, BranchTracking};
pub use cancel::{Cancel, Cancelled, InvalidArgument, Linked, Registration, is_cancelled};
pub use cherry_pick::{CHERRY_PICK_IN_PROGRESS, MISSING_COMMITS_LIMIT};
pub use line_staging::{LinePick, PickedLine};
pub use model::*;
pub use native::{ReadOptions, ReadRoute};
pub use process::{GitError, GitResult, RunOptions, observer};
pub use reads::status_arguments;
pub(crate) use comparison::patch_arguments;
pub use progress::Progress;
pub use revisions::{MAXIMUM_REWRITE_DIVERGENCE, is_small_remote_rewrite};
pub use settings::looks_like_commit_id;
pub use speed_up::{FILE_MONITOR_MINIMUM_VERSION, PathTest, SPEED_UP_WRITE, SpeedUpPlatform, parse_git_build};
pub use startup::{StartupRead, StartupResult, start_read};
pub use stash::STASH_LIST_CHANGED;
pub use submodule_details::parse_declarations;
pub use submodules::{SUBMODULE_STATUS_ARGUMENTS, submodule_path};
pub use sync_commits::SYNC_COMMIT_LIMIT;
pub use transport::{AuthenticationProfiles, GitAuthentication, GitAuthenticationKind, url_scheme_and_host};
pub use unpushed::UNPUSHED_COMMIT_LIMIT;

use anyhow::Result;
use process::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

/// A located Git executable. C#: `GitRepository.FindGit()` + the `GitRepository` instance.
#[derive(Debug, Clone)]
pub struct Git {
    pub executable: Arc<PathBuf>,
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    process: GitProcess,
    options: RwLock<ReadOptions>,
    version: OnceLock<Option<GitVersion>>,
    native: native::Native,
    helpers: helper::HelperPool,
    routes_used: std::sync::Mutex<std::collections::HashMap<&'static str, &'static str>>,
    /// Write locks and the caches of the write side (`state.rs`).
    state: state::State,
    locations: OnceLock<locations::GitLocationResolver>,
}

/// "git version 2.46.2.windows.1" gives (2, 46, 2).
pub type GitVersion = (u32, u32, u32);

/// C#: `GitLocations.ParseVersion`.
fn parse_version(text: &str) -> Option<GitVersion> {
    let rest = text.split("git version ").nth(1)?;
    let mut parts = rest.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty());
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = rest
        .strip_prefix(&format!("{major}.{minor}."))
        .and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|p| p.parse().ok())
        .unwrap_or(0);
    Some((major, minor, patch))
}

impl Git {
    /// Finds Git like `GitRepository.FindGit` (PATH, then the usual install folders). On Windows Git for Windows'
    /// `cmd\git.exe` wrapper is found first like in C#; local commands then start the real
    /// `mingw64\bin\git.exe` with the wrapper's environment (`GitProcess.Start`), so no wrapper process runs.
    pub fn find() -> Result<Git> {
        let executable = existing_executables()
            .into_iter()
            .next()
            .ok_or_else(|| git_error("Git was not found. Install Git 2.36 or later.", -1))?;
        Ok(Git::with_executable(executable))
    }

    /// Git at a known path (C#: `new GitRepository(executable)`).
    pub fn with_executable(executable: PathBuf) -> Git {
        Git::with_environment(executable, [])
    }

    /// Git at a known path with variables every command of this instance gets, before the command's own and after
    /// the process's (C#: `new GitRepository(executable, environment)`). The in-process routes honour them like the
    /// command line does: a variable that changes what Git reads (`GIT_CONFIG_GLOBAL`, `HOME`, ...) is looked up here
    /// first, and the routes that cannot follow it are left to Git.
    pub fn with_environment(executable: PathBuf, variables: impl IntoIterator<Item = (String, String)>) -> Git {
        let process = GitProcess::new(executable.clone(), variables.into_iter().collect());
        Git {
            executable: Arc::new(executable),
            inner: Arc::new(Inner {
                process,
                options: RwLock::new(ReadOptions::default()),
                version: OnceLock::new(),
                native: native::Native::new(),
                helpers: helper::HelperPool::new(),
                routes_used: Default::default(),
                state: Default::default(),
                locations: OnceLock::new(),
            }),
        }
    }

    /// Forces a route per read (the defaults are the C# app's measured choices).
    pub fn set_read_options(&self, options: ReadOptions) {
        *self.inner.options.write().unwrap() = options;
    }

    pub fn read_options(&self) -> ReadOptions {
        *self.inner.options.read().unwrap()
    }

    /// The version of this Git (one `git --version` process, cached). The in-process History read needs it to
    /// format `%aI` like Git does.
    pub fn version(&self) -> Option<GitVersion> {
        *self.inner.version.get_or_init(|| {
            let result = self.inner.process.run(&std::env::temp_dir(), &["version"], &RunOptions::default()).ok()?;
            parse_version(result.output.trim())
        })
    }

    /// Which route answered the last read of this kind (`"status"`, `"history"`, `"commit_files"`): `"native"` or
    /// `"command"`. For the dump example and the benchmarks.
    pub fn last_route(&self, read: &str) -> Option<&'static str> {
        self.inner.routes_used.lock().unwrap().get(read).copied()
    }

    pub(crate) fn used(&self, read: &'static str, native: bool) {
        self.used_route(read, if native { "native" } else { "command" });
    }

    pub(crate) fn used_route(&self, read: &'static str, route: &'static str) {
        self.inner.routes_used.lock().unwrap().insert(read, route);
    }

    /// Starts the long-lived diff-tree helper for the repository ahead of the first History selection, so the first
    /// commit file list does not wait for a process start (C#: `WarmUpAsync`). Blocking: call it on a background
    /// thread after opening. Optional, and safe to call repeatedly; a failure to start is not an error.
    pub fn warm_up(&self, location: &RepositoryLocation) {
        let _ = self.inner.helpers.try_use(self, location, |_| Ok(()));
    }

    /// Stops this library's helper processes and closes its cached handles for every checkout of the repository
    /// (C#: `CloseRepository`). Call it when the UI closes a repository, and before the app writes to a repository
    /// whose helper might hold files (a repack on Windows). Later reads reopen what they need.
    pub fn close_repository(&self, location: &RepositoryLocation) {
        self.inner.helpers.release(location);
        self.inner.native.release_handles();
    }

    /// Diff-tree helpers started so far (the dump example and the benchmarks).
    pub fn helpers_started(&self) -> usize {
        self.inner.helpers.started()
    }

    /// A variable as Git will see it: this instance's environment first, then the process's (C#: `Variable`).
    pub(crate) fn variable(&self, key: &str) -> Option<String> {
        self.inner.process.variable(key)
    }

    /// Helper processes still running in this process, across every instance (tests; C#: `HelperRegistry.Count`).
    pub fn helpers_running() -> usize {
        helper::RUNNING.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// libgit2 handles this instance opened (tests; C#: `NativeHandlesOpened`).
    pub fn native_handles_opened(&self) -> usize {
        self.native().opened.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Git processes this instance started (tests; C#: `ProcessesStarted`).
    pub fn processes_started(&self) -> usize {
        self.inner.process.started()
    }

    pub(crate) fn process(&self) -> &GitProcess {
        &self.inner.process
    }

    /// Runs Git once with this instance's environment and returns its output. `options` carries standard input
    /// (`input`), a cancellation token (`cancel`: Git and its descendants are stopped, the error is `Cancelled`) and the
    /// other switches of `RunOptions`. Does not fail on a non-zero exit: see `GitResult::ensure_success`.
    pub fn run_git(&self, directory: &Path, args: &[&str], options: &RunOptions) -> Result<GitResult> {
        self.inner.process.run(directory, args, options)
    }

    /// Where this Git reads its configuration (the answer of `git var -l`; see `locations`). The resolver starts its
    /// background confirmation on the first `current()` or `confirmed()` call.
    pub fn locations(&self) -> &locations::GitLocationResolver {
        self.inner.locations.get_or_init(|| {
            let environment = self.inner.process.environment().to_vec();
            let process = GitProcess::new(self.executable.as_ref().clone(), environment.clone());
            locations::GitLocationResolver::new(
                self.executable.as_ref().clone(),
                environment.into_iter().collect(),
                move |directory, args| {
                    let result = process.run(directory, args, &RunOptions::default()).ok()?;
                    (result.exit_code == 0).then_some(result.output)
                },
            )
        })
    }

    pub(crate) fn run(&self, directory: &Path, args: &[&str]) -> Result<GitResult> {
        self.inner.process.run(directory, args, &RunOptions::default())
    }

    /// A read that stops when `cancel` is cancelled (C#: `RunAsync(directory, args, token)`).
    pub(crate) fn run_cancellable(
        &self,
        directory: &Path,
        args: &[&str],
        cancel: Option<&Cancel>,
    ) -> Result<GitResult> {
        let options = RunOptions { cancel: cancel.cloned(), ..Default::default() };
        self.inner.process.run(directory, args, &options)
    }

    pub(crate) fn run_with(&self, directory: &Path, args: &[String], options: &RunOptions) -> Result<GitResult> {
        self.inner.process.run_owned(directory, args, options)
    }

    pub(crate) fn local_client_path(&self) -> Option<PathBuf> {
        self.inner.process.local_client().map(|c| c.executable.clone())
    }

    pub(crate) fn native(&self) -> &native::Native {
        &self.inner.native
    }





}

