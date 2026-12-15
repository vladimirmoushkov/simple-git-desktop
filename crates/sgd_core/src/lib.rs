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
mod conflicts;
mod credentials;
mod helper;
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
use parse::*;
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

/// The arguments of the checkout status, in one place: `status_command` reads with them, and the speed-up's warm-up
/// runs exactly the same command so the untracked cache it stores is the one these reads use. C#: `StatusArguments`.
///
/// `--ignore-submodules=dirty`: a submodule whose recorded commit moved is still a change, but Git does not run a
/// status inside each submodule (seconds per large submodule); `has_changes_inside` reads that afterwards.
/// `status.showUntrackedFiles=all` (for this command only): Git uses the untracked cache for `--untracked-files=all`
/// only when the configured mode is "all" too (dir.c, validate_untracked_cache). It is not set on the recursive read:
/// Git passes `-c` options on to the status it runs inside each submodule.
pub fn status_arguments(submodule_content: bool) -> &'static [&'static str] {
    if submodule_content {
        &["status", "--porcelain=v2", "--branch", "--untracked-files=all", "-z"]
    } else {
        &[
            "-c",
            "status.showUntrackedFiles=all",
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=all",
            "--ignore-submodules=dirty",
            "-z",
        ]
    }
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

    /// C#: `GitRepository.OpenAsync` (rev-parse) gives the checkout's location.
    /// The checkout's own folder with a `.git` directory is answered in-process (no `rev-parse` process), under the
    /// same conditions as the C# `TryReopenWorkspace`; anything else asks Git.
    pub fn open(&self, path: &Path) -> Result<RepositoryLocation> {
        if self.read_options().status != ReadRoute::Command
            && let Some(location) = native::try_open(self, path)
        {
            self.used("open", true);
            return Ok(location);
        }
        self.used("open", false);
        let path = full_path(path);
        let info = self.run(
            &path,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-common-dir",
                "--absolute-git-dir",
                "--is-bare-repository",
                "--is-inside-work-tree",
                "--show-toplevel",
            ],
        )?;
        let values = lines(&info.output);
        if info.exit_code == 128 && values.len() == 4 && values[2] == "true" && values[3] == "false" {
            return Ok(RepositoryLocation {
                common_directory: path_of(values[0]),
                git_directory: path_of(values[1]),
                worktree_path: None,
                is_bare: true,
            });
        }
        info.ensure_success(&[])?;
        if values.len() == 5 && values[2] == "false" && values[3] == "true" {
            return Ok(RepositoryLocation {
                common_directory: path_of(values[0]),
                git_directory: path_of(values[1]),
                worktree_path: Some(path_of(values[4])),
                is_bare: false,
            });
        }
        Err(git_error("Open a checkout directory or a bare repository.", -1))
    }

    /// C#: `ReadWorkspaceStatusAsync` (porcelain v2 with branch headers; the libgit2 route when the index has at
    /// most 12,000 entries, with RouteSelector's rules). `Change` order is Git's.
    pub fn status(&self, location: &RepositoryLocation) -> Result<RepositoryStatus> {
        let started = std::time::Instant::now();
        let options = self.read_options();
        let key = location.git_directory.to_string_lossy().to_string();
        let native_allowed = location.worktree_path.is_some() && self.use_native_status(location, options);
        if native_allowed {
            let status = native::try_read_status(self, location);
            self.native().routes.record(
                &key,
                true,
                if status.is_some() { started.elapsed().as_secs_f64() * 1000.0 } else { f64::INFINITY },
            );
            if let Some(status) = status {
                self.used("status", true);
                return Ok(status);
            }
        }
        let started = std::time::Instant::now();
        let status = self.status_command(location)?;
        self.used("status", false);
        if location.worktree_path.is_some() {
            self.native().routes.record(&key, false, started.elapsed().as_secs_f64() * 1000.0);
        }
        Ok(status)
    }

    /// C#: `UseNativeStatus`.
    fn use_native_status(&self, location: &RepositoryLocation, options: ReadOptions) -> bool {
        match options.status {
            ReadRoute::Native => true,
            ReadRoute::Command => false,
            ReadRoute::Auto | ReadRoute::Helper => {
                native::read_index_header(&location.git_directory.join("index"))
                    .is_some_and(|(_, count)| count <= options.native_status_entry_limit)
                    && self.native().routes.prefer_native(&location.git_directory.to_string_lossy())
            }
        }
    }

    /// The workspace status on the command route: `git status` without the submodules' content
    /// (`RepositoryStatus::submodule_content` false) unless a configuration sets a submodule ignore rule, where Git's
    /// own answer is read in full (see `can_leave_submodule_content`). C#: the command route of
    /// `ReadWorkspaceStatusAsync`.
    pub fn status_command(&self, location: &RepositoryLocation) -> Result<RepositoryStatus> {
        self.read_status_command(location, !self.can_leave_submodule_content(location))
    }

    /// `git status` as Git reports it, looking inside every submodule (`RepositoryStatus::submodule_content` true).
    /// C#: `GetStatusAsync(repository, token)`.
    pub fn status_recursive(&self, location: &RepositoryLocation) -> Result<RepositoryStatus> {
        self.read_status_command(location, true)
    }

    /// C#: `GetStatusAsync(repository, submoduleContent, token)`.
    fn read_status_command(&self, location: &RepositoryLocation, submodule_content: bool) -> Result<RepositoryStatus> {
        let Some(worktree) = &location.worktree_path else {
            let tip = self.resolve_tip(location)?;
            return Ok(RepositoryStatus { head: tip, ..Default::default() });
        };
        let result = self.run(worktree, status_arguments(submodule_content))?;
        result.ensure_success(&[])?;
        let status = parse_status(&result.output, operation(&location.git_directory))?;
        Ok(RepositoryStatus { submodule_content, ..status })
    }

    /// C#: `ResolveTipAsync`.
    pub fn resolve_tip(&self, location: &RepositoryLocation) -> Result<Option<String>> {
        let result = self.run(location.command_directory(), &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])?;
        result.ensure_success(&[1])?;
        Ok(if result.exit_code == 0 { Some(result.output.trim().to_string()) } else { None })
    }

    /// Worktrees for the worktree selector. C#: `ListWorktreesAsync` (`worktree list --porcelain`).
    pub fn worktrees(&self, location: &RepositoryLocation) -> Result<Vec<Worktree>> {
        let result = self.run(location.command_directory(), &["worktree", "list", "--porcelain", "-z"])?;
        result.ensure_success(&[])?;
        Ok(parse_worktrees(&result.output))
    }

    /// Local branches for the branch selector, with the worktree that has each checked out.
    /// C#: `ListBranchesAsync` / `BranchReference`.
    pub fn branches(&self, location: &RepositoryLocation) -> Result<Vec<BranchReference>> {
        let result = self.run(
            location.command_directory(),
            &["for-each-ref", "--sort=refname", "--format=%(refname)%00%(worktreepath)", "refs/heads/"],
        )?;
        result.ensure_success(&[])?;
        Ok(parse_branches(&result.output))
    }

    /// One page of History from `tip` (page 0 = newest). C#: `OpenHistory(location, tip, 200).ReadPageAsync(page)`;
    /// the first 256 commits come from libgit2 like the C# native route, later pages from `git log`.
    /// `tip` is a commit ID or anything Git resolves to a commit (a branch name, `HEAD`).
    pub fn history_page(
        &self,
        location: &RepositoryLocation,
        tip: &str,
        page: usize,
        page_size: usize,
    ) -> Result<StreamPage<Commit>> {
        let page_size = page_size.max(1);
        let tip = self.resolve_commit(location, tip)?;
        let skip = page * page_size;
        let wanted = page_size + 1; // one more than the page tells whether there is a next page
        let options = self.read_options();

        let mut commits: Option<Vec<Commit>> = None;
        if options.history != ReadRoute::Command
            && tip.len() == 40
            && skip + wanted <= native::RECENT_HISTORY_LIMIT
            && let Some(recent) = native::try_read_recent_history(self, location, &tip)
            && (recent.commits.len() >= skip + wanted || recent.complete)
        {
            commits = Some(recent.commits.into_iter().skip(skip).take(wanted).collect());
        }
        self.used("history", commits.is_some());
        let mut commits = match commits {
            Some(commits) => commits,
            None => self.history_command(location, &tip, skip, wanted)?,
        };
        let has_next = commits.len() > page_size;
        commits.truncate(page_size);
        Ok(StreamPage { number: page, items: commits, has_next })
    }

    /// `git log` for History on the command route (C#: `StreamHistoryAsync`), `count` commits after `skip`.
    pub fn history_command(
        &self,
        location: &RepositoryLocation,
        tip: &str,
        skip: usize,
        count: usize,
    ) -> Result<Vec<Commit>> {
        ensure_object_id(tip)?;
        let mut args: Vec<String> =
            ["log", "-z", "--no-notes", "--format=%H%x00%P%x00%an%x00%aI%x00%s", "--encoding=UTF-8"]
                .iter()
                .map(|s| s.to_string())
                .collect();
        if skip > 0 {
            args.push(format!("--skip={skip}"));
        }
        args.push(format!("--max-count={count}"));
        args.push(tip.to_string());
        args.push("--".into());
        let result = self.run_with(location.command_directory(), &args, &RunOptions::default())?;
        result.ensure_success(&[])?;
        Ok(parse_history(&result.output))
    }

    /// A full object ID as is, anything else through `rev-parse --verify --quiet <name>^{commit}`.
    fn resolve_commit(&self, location: &RepositoryLocation, tip: &str) -> Result<String> {
        if is_object_id(tip) {
            return Ok(tip.to_ascii_lowercase());
        }
        let spec = format!("{tip}^{{commit}}");
        let result = self.run(location.command_directory(), &["rev-parse", "--verify", "--quiet", &spec])?;
        result.ensure_success(&[1])?;
        if result.exit_code != 0 {
            return Err(git_error(format!("{tip} is not a commit."), 1));
        }
        Ok(result.output.trim().to_string())
    }

    /// Files changed by `commit` against `parent` (None = first parent). C#: `ListCommitFilesAsync`.
    pub fn commit_files(
        &self,
        location: &RepositoryLocation,
        commit: &str,
        parent: Option<&str>,
    ) -> Result<Vec<CommitFile>> {
        let commit = self.resolve_commit(location, commit)?;
        let parent = match parent {
            Some(parent) => Some(self.resolve_commit(location, parent)?),
            None => None,
        };
        let options = self.read_options();
        // C#: CommitFilesRoute. A warm helper answers in milliseconds on any repository size; without one, small
        // repositories are answered in-process and larger ones start the helper (one process start, like the
        // command line, and the following selections are cheap).
        let route = match options.commit_files {
            ReadRoute::Auto => {
                if self.inner.helpers.is_warm(location) {
                    ReadRoute::Helper
                } else if location.worktree_path.is_some()
                    && native::read_index_header(&location.git_directory.join("index"))
                        .is_some_and(|(_, count)| count <= options.native_status_entry_limit)
                {
                    ReadRoute::Native
                } else {
                    ReadRoute::Helper
                }
            }
            route => route,
        };
        if route == ReadRoute::Native
            && commit.len() == 40
            && let Some(files) = native::try_list_commit_files(self, location, &commit, parent.as_deref())
        {
            self.used("commit_files", true);
            return Ok(files);
        }
        if matches!(route, ReadRoute::Native | ReadRoute::Helper)
            && let Some(files) = self.commit_files_helper(location, &commit, parent.as_deref())
        {
            self.used_route("commit_files", "helper");
            return Ok(files);
        }
        self.used("commit_files", false);
        self.commit_files_command(location, &commit, parent.as_deref())
    }

    /// C#: `TryListCommitFilesWithHelperAsync`. A parent that is not given is the first parent, read from the commit
    /// object (the command route names it the same way); the helper compares like `git diff A B`, which differs from
    /// plumbing only through some settings and submodule rules, so those cases are left to the command line.
    fn commit_files_helper(
        &self,
        location: &RepositoryLocation,
        commit: &str,
        parent: Option<&str>,
    ) -> Option<Vec<CommitFile>> {
        if !is_object_id(commit) {
            return None;
        }
        let first_parent;
        let parent = match parent {
            Some(parent) => Some(parent),
            None => {
                first_parent = native::first_parent(self, location, commit)?;
                first_parent.as_deref()
            }
        };
        if parent.is_some() && !native::porcelain_diff_matches_plumbing(self, location) {
            return None;
        }
        let commit = commit.to_ascii_lowercase();
        let parent = parent.map(str::to_ascii_lowercase);
        let changes =
            self.inner.helpers.try_use(self, location, |helper| helper.changes(&commit, parent.as_deref()))?;
        if parent.is_some() && changes.iter().any(|c| c.source_mode == "160000" || c.target_mode == "160000") {
            return None;
        }
        Some(changes.into_iter().map(|c| CommitFile { path: c.path, old_path: c.old_path, code: c.status }).collect())
    }

    /// C#: `ListCommitFilesWithProcessAsync`. Without a parent, a root commit is compared with the empty tree and any
    /// other commit with its first parent.
    pub fn commit_files_command(
        &self,
        location: &RepositoryLocation,
        commit: &str,
        parent: Option<&str>,
    ) -> Result<Vec<CommitFile>> {
        ensure_object_id(commit)?;
        let first_parent;
        let parent = match parent {
            Some(parent) => Some(parent),
            None => {
                // `diff-tree` alone prints nothing for a merge: name the first parent.
                let spec = format!("{commit}^1");
                let result = self.run(location.command_directory(), &["rev-parse", "--verify", "--quiet", &spec])?;
                result.ensure_success(&[1])?;
                first_parent = result.output.trim().to_string();
                if result.exit_code == 0 { Some(first_parent.as_str()) } else { None }
            }
        };
        let args: Vec<&str> = match parent {
            None => {
                vec!["diff-tree", "--root", "--no-commit-id", "-r", "--name-status", "-z", "-M", "-l500", commit, "--"]
            }
            Some(parent) => {
                ensure_object_id(parent)?;
                vec!["diff", "--name-status", "-z", "-M", "-l500", parent, commit, "--"]
            }
        };
        let result = self.run(location.command_directory(), &args)?;
        result.ensure_success(&[])?;
        Ok(parse_name_status(&result.output))
    }

    /// The patch for one file, complete (no line limit). C#: `ReadPreviewDiffLinesAsync(location, request,
    /// PatchReadOptions.Complete)`: a small text file's working or commit patch is made in-process when every guard
    /// holds (`native_patch`), byte-identical to Git's output; otherwise `git diff`.
    pub fn patch(&self, location: &RepositoryLocation, request: &DiffRequest) -> Result<Vec<PatchLine>> {
        let mut preview = None;
        if self.read_options().patch != native::ReadRoute::Command
            && request.old_path.is_none()
            && !request.full_context
            && !request.ignore_whitespace
            && location.worktree_path.as_ref().is_some_and(|worktree| native::same_path(worktree, &request.directory))
        {
            preview = match request.kind {
                DiffKind::Worktree => native_patch::try_small_working_patch(self, location, request),
                DiffKind::Commit if request.commit.as_ref().is_some_and(|c| c.len() == 40) => {
                    native_patch::try_small_commit_patch(self, location, request)
                }
                _ => None,
            };
        }
        self.used("patch", preview.is_some());
        if let Some(text) = preview {
            return Ok(parse_patch(&split_patch_lines(&text, 1024 * 1024)));
        }
        let args = display_arguments(request)?;
        let options = RunOptions { literal_paths: true, ..Default::default() };
        let result = self.run_with(&request.directory, &args, &options)?;
        result.ensure_success(if request.kind == DiffKind::Untracked { &[1] } else { &[] })?;
        // PatchReadOptions.Complete: lines up to 1 MiB of characters, carriage returns kept.
        Ok(parse_patch(&split_patch_lines(&result.output, 1024 * 1024)))
    }

    /// Writes the full patch of `request` (Git's own output, no limits) to `destination` while Git runs. Untracked
    /// files compare with `/dev/null`, where Git's exit code 1 means "different". Cancelling stops Git. C#:
    /// `ExportDiffAsync`.
    pub fn export_diff(
        &self,
        request: &DiffRequest,
        destination: &mut dyn std::io::Write,
        cancel: Option<&Cancel>,
    ) -> Result<()> {
        let args = patch_arguments(request)?;
        self.process().copy_output(&request.directory, &args, destination, request.kind == DiffKind::Untracked, cancel)
    }

    /// `user.name` / `user.email` as Git resolves them for this checkout (the composer's identity). None when
    /// neither is set. C#: `ReadConfiguredAuthorAsync`.
    pub fn identity(&self, location: &RepositoryLocation) -> Result<Option<Identity>> {
        let result = self.run(
            location.command_directory(),
            &["config", "--includes", "--null", "--show-scope", "--get-regexp", "^user\\.(name|email)$"],
        )?;
        result.ensure_success(&[1])?;
        let (mut name, mut email) = (String::new(), String::new());
        let fields: Vec<&str> = result.output.split('\0').collect();
        let mut index = 0;
        while index + 1 < fields.len() && !fields[index].is_empty() {
            match fields[index + 1].split_once('\n') {
                Some(("user.name", value)) => name = value.to_string(),
                Some(("user.email", value)) => email = value.to_string(),
                _ => {}
            }
            index += 2;
        }
        Ok(if name.is_empty() && email.is_empty() { None } else { Some(Identity { name, email }) })
    }

    /// Full text of one side for syntax colouring (None when binary or over the limits). C#: `ReadDiffSideAsync`.
    pub fn side_text(
        &self,
        location: &RepositoryLocation,
        request: &DiffRequest,
        new_side: bool,
    ) -> Result<Option<String>> {
        const SYNTAX_SOURCE_LIMIT: u64 = 2 * 1024 * 1024;
        let old = !new_side;
        let path =
            if old { request.old_path.clone().unwrap_or_else(|| request.path.clone()) } else { request.path.clone() };
        if !old && matches!(request.kind, DiffKind::Worktree | DiffKind::Untracked | DiffKind::Conflict) {
            let file = full_path(request.directory.join(&path));
            let directory = full_path(&request.directory);
            if !file.starts_with(&directory) || file == directory {
                return Ok(None);
            }
            return Ok(read_working_file(&file, SYNTAX_SOURCE_LIMIT));
        }
        let revision: Option<&str> = match request.kind {
            DiffKind::Untracked => None,
            DiffKind::Worktree => Some(""),
            DiffKind::Index => Some(if old { "HEAD" } else { "" }),
            DiffKind::Conflict => Some("HEAD"),
            DiffKind::Commit => {
                if old {
                    request.parent.as_deref()
                } else {
                    request.commit.as_deref()
                }
            }
        };
        let Some(revision) = revision else { return Ok(None) };
        if self.read_options().patch != native::ReadRoute::Command
            && let Some(text) = native_patch::try_blob_side(self, location, request, revision, &path)
        {
            return Ok(text);
        }
        let spec = format!("{revision}:{path}");
        let size = self.run(&request.directory, &["cat-file", "-s", &spec])?;
        let Ok(bytes) = size.output.trim().parse::<u64>() else { return Ok(None) };
        if size.exit_code != 0 || bytes > SYNTAX_SOURCE_LIMIT {
            return Ok(None);
        }
        let (exit_code, body, _) = self.inner.process.run_bytes(
            &request.directory,
            &["cat-file".to_string(), "blob".to_string(), spec],
            &RunOptions { output_limit: Some(SYNTAX_SOURCE_LIMIT as usize + 1), ..Default::default() },
        )?;
        Ok(if exit_code == 0 { source_text::syntax_source(&body) } else { None })
    }
}

/// C#: the working-file branch of `ReadDiffSideAsync`: at most 2 MiB, no link, decoded like a `StreamReader` (byte order
/// marks honoured, see `source_text`), no NUL.
fn read_working_file(path: &Path, limit: u64) -> Option<String> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > limit {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    source_text::syntax_source(&bytes)
}

/// `patch_arguments` for a patch that is parsed for display (`Git::patch`). `diff.suppressBlankEmpty` is forced off:
/// with it Git prints a blank context line as an empty line, which the parser reads as the end of a hunk (and the
/// line numbers after it shift). An exported patch (`export_diff`) keeps the user's setting.
pub(crate) fn display_arguments(request: &DiffRequest) -> Result<Vec<String>> {
    let mut args = vec!["-c".to_string(), "diff.suppressBlankEmpty=false".to_string()];
    args.extend(patch_arguments(request)?);
    Ok(args)
}

/// C#: `PatchArguments`.
pub(crate) fn patch_arguments(request: &DiffRequest) -> Result<Vec<String>> {
    let mut flags: Vec<String> = [
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-relative",
        "--diff-algorithm=myers",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--output-indicator-new=+",
        "--output-indicator-old=-",
        "--output-indicator-context= ",
        "--submodule=short",
        "-M",
        "-l500",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    flags.push(if request.full_context { "--unified=1000000".into() } else { "--unified=3".into() });
    if request.ignore_whitespace {
        flags.push("--ignore-all-space".into());
    }
    let paths: Vec<String> = match &request.old_path {
        Some(old) if *old != request.path => vec![old.clone(), request.path.clone()],
        _ => vec![request.path.clone()],
    };
    let mut args: Vec<String> = Vec::new();
    match request.kind {
        DiffKind::Untracked => {
            args.extend(["diff".to_string(), "--no-index".to_string()]);
            args.extend(flags);
            args.extend(["--".to_string(), "/dev/null".to_string(), request.path.clone()]);
        }
        DiffKind::Commit => {
            let commit = request.commit.as_deref().unwrap_or("");
            ensure_object_id(commit)?;
            match &request.parent {
                None => {
                    args.extend(["diff-tree", "--root", "--no-commit-id", "-r", "-p"].map(String::from));
                    args.extend(flags);
                    args.push(commit.to_string());
                }
                Some(parent) => {
                    ensure_object_id(parent)?;
                    args.push("diff".into());
                    args.extend(flags);
                    args.push(parent.clone());
                    args.push(commit.to_string());
                }
            }
            args.push("--".into());
            args.extend(paths);
        }
        DiffKind::Index => {
            args.extend(["diff".to_string(), "--cached".to_string()]);
            args.extend(flags);
            args.push("--".into());
            args.extend(paths);
        }
        DiffKind::Conflict => {
            // Unmerged: plain "git diff" prints a combined diff; against HEAD the conflict markers are added lines.
            args.push("diff".into());
            args.extend(flags);
            args.push("HEAD".into());
            args.push("--".into());
            args.extend(paths);
        }
        DiffKind::Worktree => {
            args.push("diff".into());
            args.extend(flags);
            args.push("--".into());
            args.extend(paths);
        }
    }
    Ok(args)
}
