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

mod address_above;
mod ancestry;
mod attribute_lines;
mod blame;
mod branch_compare;
mod branch_details;
mod cache_tree;
mod cancel;
mod cherry_pick;
mod command_words;
mod commit_graph;
mod comparison;
mod config_context;
mod config_value;
mod conflicts;
mod connectivity;
mod credentials;
mod errors;
mod file_history;
mod file_mode;
mod file_text;
mod filter_commands;
mod folded_names;
mod grep;
mod held_file;
mod history;
mod history_search;
mod hunk_name;
mod ignore_lines;
mod ignored_submodules;
mod index;
mod inside;
mod inventory;
pub mod kept_commits;
pub mod layout;
mod lfs;
mod line_staging;
mod links;
pub mod locations;
mod message_text;
mod model;
mod mutation;
mod names_above;
mod native;
mod native_conflict_side;
mod native_diff_drivers;
mod native_ignore;
mod native_incremental;
mod native_lfs;
mod native_notes;
mod native_open;
mod native_patch;
mod native_picks;
mod native_remote_config;
mod native_renames;
mod native_rows;
mod native_stale;
mod native_stash_apply;
mod native_stash_push;
mod native_worktree_remove;
mod native_worktree_setup;
mod native_worktrees;
pub mod native_write;
mod network;
mod network_auth;
mod network_certificates;
mod network_clone_files;
mod network_conn;
mod network_current;
mod network_cuts;
mod network_error;
mod network_native;
mod network_packed;
mod network_policy;
mod network_pull;
mod network_push_check;
mod network_push_notes;
mod network_refs;
mod network_retry;
mod network_sign_in_scope;
mod network_ssh;
mod network_ssh_address;
mod network_ssh_choice;
mod network_ssh_program;
mod network_stage;
mod network_wait;
mod not_there;
mod object_id;
mod one_server;
pub mod operations;
mod other_repository;
mod pack_commits;
mod parse;
mod partial_clone;
mod patchformat;
mod path_rule;
mod paths;
#[cfg(feature = "pattern-probe")]
#[doc(hidden)]
pub mod pattern_probe;
mod plain_file;
mod process;
mod process_tree;
mod program_arguments;
mod program_lookup;
mod progress;
mod reads;
mod recorded_text;
mod ref_store;
mod repository;
mod revisions;
mod same_names;
mod scan_gate;
mod set_aside;
mod settings;
mod source_text;
mod speed_up;
mod ssh_askpass;
mod stamp;
mod startup;
mod stash;
mod state;
mod submodule_add;
mod submodule_checkout;
mod submodule_clone;
mod submodule_config;
mod submodule_details;
mod submodule_folder;
mod submodule_in_use;
mod submodule_native;
mod submodule_remove;
mod submodule_unfinished;
mod submodule_update;
mod submodules;
mod sync_commits;
mod tracked;
mod trailer_block;
mod transport;
mod unpushed;
mod worktree_place;
mod write_guard;
mod written;

#[cfg(test)]
mod index_tests;
#[cfg(test)]
mod native_mode_tests;
#[cfg(test)]
mod native_walk_tests;
#[cfg(test)]
mod route_selector_tests;
/// Lets the unit tests share the integration tests' harness, which names this crate `sgd_core`.
#[cfg(test)]
extern crate self as sgd_core;

pub use blame::{
    BLAME_BYTE_LIMIT, Blame, BlameAt, BlameBehindIgnored, BlameCheckoutNotShown, BlameCommit, BlameEvent, BlameGroup,
    BlameIgnored, BlameIgnoredShown, BlamePrevious, BlameRequest,
};
pub use branch_compare::{BranchComparison, CommonCommit};
pub use branch_details::{BranchDetails, BranchTracking};
pub use cancel::{Cancel, CancelOnDrop, Cancelled, InvalidArgument, Linked, Registration, is_cancelled};
pub use cherry_pick::{CHERRY_PICK_IN_PROGRESS, MISSING_COMMITS_LIMIT};
#[cfg(test)]
pub(crate) use comparison::display_arguments;
pub(crate) use comparison::patch_arguments;
pub use config_context::{git_for_windows_roots, git_for_windows_roots_for};
pub use config_value::shown_address;
pub use file_history::{FileHistoryEntry, FileHistoryFrom, FileHistoryPage, FileHistoryPlace, FileHistoryRequest};
pub use file_text::{FILE_VIEW_LIMIT, FileText};
pub use grep::{
    BadPattern, GrepContent, GrepFile, GrepLimits, GrepLine, GrepPlace, GrepRequest, GrepSummary, GrepUnread,
    PATTERN_REFUSED, PatternKind,
};
pub use inventory::{BranchParts, BranchesRead};
pub use line_staging::{LinePick, PickedLine};
pub use model::*;
pub use native::{ReadOptions, ReadRoute};
pub use parse::MERGE_IN_PROGRESS;
#[doc(hidden)]
pub use partial_clone::unchanged_for_tests as partial_clone_unchanged_for_tests;

/// How many whole-history reads were answered through a commit-graph file in this process (for tests).
#[doc(hidden)]
pub fn commit_graph_uses_for_tests() -> usize {
    commit_graph::USES.load(std::sync::atomic::Ordering::Relaxed)
}

/// How many objects this thread looked at to see whether everything is here that a fetch brings a name for.
#[doc(hidden)]
pub fn connectivity_steps_for_tests() -> usize {
    connectivity::STEPS.get()
}

/// How many commits a walk took out of packs by itself, without libgit2, in this process (for tests).
#[doc(hidden)]
pub fn pack_commits_read_for_tests() -> usize {
    pack_commits::READ.load(std::sync::atomic::Ordering::Relaxed)
}
pub use inside::{AtPath, Stands, look_inside, stands_at};
pub use native_ignore::IgnoreAnswer;
pub use native_incremental::WatchJournal;
pub use native_write::abort::MergeToAbort;
pub use native_write::discard::{COPY_LIMIT, CannotKeep, DiscardList, DiscardPreview, Discarded, Keep};
pub use native_write::half_made::{HalfMadeKind, HalfMadeRefusal, HalfMadeWorktree, half_made_refusal};
pub use native_write::interrupted_merge::{
    InterruptedMerge, InterruptedMergeChanged, InterruptedMergeState, interrupted_merge_changed,
};
pub use native_write::lfs_contents::LargeFilesDownloaded;
pub use native_write::rewrite::{UndoLeavesOut, undo_leaves_out};
pub use native_write::staging::{StageDeletes, stage_deletes};
pub use native_write::stopped_switch::StoppedSwitch;
pub use native_write::{merge_cancelled_before_commit, partial_write};
pub use network::address_with_a_secret;
pub use network_auth::{
    CredentialStore, DEFAULT_CONNECT_TIMEOUT, DEFAULT_READ_TIMEOUT, SaveOutcome, SigningPassphrases, SigningQuestion,
    StoredCredential, SystemCredentialStore, normalize_origin, origin_of,
};
#[doc(hidden)]
pub use network_clone_files::{
    set_clone_own_writer_for_tests, set_clone_rewrite_panic_for_tests, set_clone_worker_panic_for_tests,
};
pub use network_error::{
    CertificateChanged, HostKeyChanged, LargeFiles, NeedsPassphrase, NeedsSignIn, NetworkRefused, PushEnd, PushUnsure,
    RedirectRefused, SignInPlace, SignInReason, SshPurpose, SshQuestion, SshQuestionKind, TimedOut, UnknownHostKey,
    UntrustedCertificate, certificate_changed, host_key_changed, needs_passphrase, needs_sign_in, network_refused,
    push_unsure, redirect_refused, ssh_question, timed_out, unknown_host_key, untrusted_certificate,
};
pub use network_sign_in_scope::{RepositorySignIn, repository_key};
#[doc(hidden)]
pub use network_ssh_address::arguments_for_ssh;
#[doc(hidden)]
pub use network_wait::server_wait_answer_for_tests;
pub use process::{Busy, GitError, GitResult, RunOptions, Unsupported, busy, observer, unsupported};
pub use progress::Progress;
pub use reads::status_arguments;
pub use revisions::{MAXIMUM_REWRITE_DIVERGENCE, is_small_remote_rewrite};
pub use set_aside::LostFiles;
pub use settings::escape_user;
pub use settings::looks_like_commit_id;
pub use speed_up::{FILE_MONITOR_MINIMUM_VERSION, PathTest, SPEED_UP_WRITE, SpeedUpPlatform, parse_git_build};
pub use ssh_askpass::answer_ssh_question;
#[doc(hidden)]
pub use stamp::{file_state, index_state};
pub use startup::{StartupRead, StartupResult, start_read};
pub use stash::STASH_LIST_CHANGED;
pub use submodule_details::parse_declarations;
pub use submodule_remove::{LostWithSubmodule, StayingRepository, StaysWithSubmodule};
pub use submodules::{SUBMODULE_STATUS_ARGUMENTS, submodule_path};
pub use sync_commits::SYNC_COMMIT_LIMIT;
pub use transport::{
    AuthenticationProfiles, GitAuthentication, GitAuthenticationKind, address_has_no_host, url_scheme_and_host,
};
pub use unpushed::UNPUSHED_COMMIT_LIMIT;
pub use write_guard::{
    NOT_YET_WITH_CONDITION, NOT_YET_WITH_GRAFTS, NOT_YET_WITH_REPLACED, NOT_YET_WITH_SHA256, PACKED_REFS_NOT_IN_ORDER,
    READ_ONLY_REFTABLE, WriteKind,
};

use anyhow::Result;
use process::*;
use std::path::Path;
#[cfg(any(feature = "command-git", test))]
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock};

/// What reads repositories in this app, for Settings and the diagnostics: "built-in (libgit2 2.0.0)".
pub fn engine_description() -> String {
    let (major, minor, revision) = git2::Version::get().libgit2_version();
    format!("built-in (libgit2 {major}.{minor}.{revision})")
}

/// The Git of the app. In the app it is the built-in engine (`Git::native`: libgit2 and our own code, no Git program
/// is looked for, located or started; what it cannot do yet is `Unsupported`). A command Git (`Git::find`,
/// `with_executable`, `with_environment`) runs a Git program as the C# app did; the tests that compare against Git
/// and the fixtures use it, and so do the reads that have not been ported yet in the lanes that own them.
/// C#: `GitRepository.FindGit()` + the `GitRepository` instance.
#[derive(Debug, Clone)]
pub struct Git {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    process: GitProcess,
    /// The variables this instance was given (`HOME`, `GIT_CONFIG_GLOBAL`, ...), kept here so that nothing but the
    /// command runner needs the process object to know them.
    variables: Vec<(String, String)>,
    options: RwLock<ReadOptions>,
    version: OnceLock<Option<GitVersion>>,
    native: native::Native,
    routes_used: std::sync::Mutex<std::collections::HashMap<&'static str, &'static str>>,
    /// Write locks and the caches of the write side (`state.rs`).
    state: state::State,
    locations: OnceLock<locations::GitLocationResolver>,
    /// Where the built-in engine reads configuration (native mode only; see `config_context`).
    config: OnceLock<config_context::ConfigContext>,
    /// Sign-ins, approvals and trust decisions of the network engine (`network_auth.rs`).
    network: network_auth::NetworkSettings,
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
    #[cfg(feature = "command-git")]
    pub fn find() -> Result<Git> {
        let executable = existing_executables()
            .into_iter()
            .next()
            .ok_or_else(|| git_error("Git was not found. Install Git 2.36 or later.", -1))?;
        Ok(Git::with_executable(executable))
    }

    /// Git at a known path (C#: `new GitRepository(executable)`).
    #[cfg(feature = "command-git")]
    pub fn with_executable(executable: PathBuf) -> Git {
        Git::with_environment(executable, [])
    }

    /// Git at a known path with variables every command of this instance gets, before the command's own and after
    /// the process's (C#: `new GitRepository(executable, environment)`). The in-process routes honour them like the
    /// command line does: a variable that changes what Git reads (`GIT_CONFIG_GLOBAL`, `HOME`, ...) is looked up here
    /// first, and the routes that cannot follow it are left to Git.
    #[cfg(feature = "command-git")]
    pub fn with_environment(executable: PathBuf, variables: impl IntoIterator<Item = (String, String)>) -> Git {
        Git::build(GitProcess::new(executable, variables.into_iter().collect()))
    }

    /// The built-in Git engine: no Git program is looked for or started, ever. `variables` are the instance's own
    /// environment (`HOME`, `GIT_CONFIG_GLOBAL`, ... as `with_environment` takes them; the process's follow). A read
    /// the engine cannot do yet fails with `Unsupported` and is recorded (`cli_attempts`).
    pub fn native(variables: impl IntoIterator<Item = (String, String)>) -> Git {
        native_write::flush::start();
        Git::build(GitProcess::native(variables.into_iter().collect()))
    }

    fn build(process: GitProcess) -> Git {
        Git {
            inner: Arc::new(Inner {
                variables: process.environment().to_vec(),
                process,
                options: RwLock::new(ReadOptions::default()),
                version: OnceLock::new(),
                native: native::Native::new(),
                routes_used: Default::default(),
                state: Default::default(),
                locations: OnceLock::new(),
                config: OnceLock::new(),
                network: Default::default(),
            }),
        }
    }

    /// True for the built-in engine (`Git::native`).
    pub fn is_native(&self) -> bool {
        self.inner.process.executable().is_none()
    }

    /// The Git program of a command Git; None for the built-in engine.
    pub fn executable(&self) -> Option<&Path> {
        self.inner.process.executable()
    }

    /// The commands a built-in engine instance was asked to run (and could not), oldest first, at most 64: each the
    /// operation name (`status`, `diff-tree --stdin`). Always empty for a command Git.
    pub fn cli_attempts(&self) -> Vec<String> {
        self.inner.process.attempts()
    }

    /// How many times any built-in engine instance of this process was asked to run a Git program. The app's tests
    /// assert it stays 0.
    pub fn cli_attempts_total() -> usize {
        process::cli_attempts_total()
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
        if self.is_native() {
            // There is no Git program to ask. The reads that need the version (History's `%aI`) decline, and a decline
            // is `Unsupported`.
            return None;
        }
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

    /// Where a read that has two routes would turn to its command route: the built-in engine has none, so the read is
    /// `Unsupported` with the reason the in-process answer declined, and no Git program is asked (no attempt is
    /// recorded). A command Git goes on to its command route.
    pub(crate) fn no_command_route(&self, operation: &str, reason: impl FnOnce() -> String) -> Result<()> {
        if self.is_native() { Err(process::unsupported_error(operation, reason())) } else { Ok(()) }
    }

    pub(crate) fn used(&self, read: &'static str, native: bool) {
        self.used_route(read, if native { "native" } else { "command" });
    }

    pub(crate) fn used_route(&self, read: &'static str, route: &'static str) {
        self.inner.routes_used.lock().unwrap().insert(read, route);
    }

    /// Closes this library's cached handles for every checkout of the repository (C#: `CloseRepository`). Call it
    /// when the UI closes a repository, and before the app writes to a repository whose files a handle might hold (a
    /// repack on Windows). Later reads reopen what they need.
    pub fn close_repository(&self, _location: &RepositoryLocation) {
        self.inner.native.release_handles();
    }

    /// Git is about to replace packs in this object folder (`objects` of a repository): the handles that nobody uses are
    /// closed now, one in use when its read ends, for each checkout that reads objects from there. On Windows Git cannot
    /// delete a pack that is mapped. The next read opens what it needs.
    pub fn release_objects(&self, objects: &std::path::Path) {
        self.inner.native.release_objects(objects);
    }

    /// A variable as Git will see it: this instance's environment first, then the process's (C#: `Variable`).
    pub(crate) fn variable(&self, key: &str) -> Option<String> {
        // (the last variable of the instance wins; names compare ignoring case on Windows)
        let same = |name: &str| if cfg!(windows) { name.eq_ignore_ascii_case(key) } else { name == key };
        self.inner
            .variables
            .iter()
            .rev()
            .find(|(name, _)| same(name))
            .map(|(_, value)| value.clone())
            .or_else(|| std::env::var(key).ok())
    }

    /// As [`Git::variable`], with a value that is not UTF-8 text told from one that is not set.
    pub(crate) fn variable_os(&self, key: &str) -> Option<std::ffi::OsString> {
        self.variable(key).map(Into::into).or_else(|| std::env::var_os(key))
    }

    /// The variables this instance was given, in order (not the process's).
    pub(crate) fn instance_variables(&self) -> &[(String, String)] {
        &self.inner.variables
    }

    /// libgit2 handles this instance opened (tests; C#: `NativeHandlesOpened`).
    pub fn native_handles_opened(&self) -> usize {
        self.engine().opened.load(std::sync::atomic::Ordering::Relaxed)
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
            // The built-in engine: the answer comes from the configuration context, with no process and no cache file.
            #[cfg(feature = "command-git")]
            {
                let environment = self.inner.process.environment().to_vec();
                if let Some(executable) = self.inner.process.executable().map(Path::to_path_buf) {
                    let process = GitProcess::new(executable.clone(), environment.clone());
                    return locations::GitLocationResolver::new(
                        executable,
                        environment.into_iter().collect(),
                        move |directory, args| {
                            let result = process.run(directory, args, &RunOptions::default()).ok()?;
                            (result.exit_code == 0).then_some(result.output)
                        },
                    );
                }
            }
            locations::GitLocationResolver::fixed(self.config_context().locations())
        })
    }

    /// Where the built-in engine reads configuration (the instance's variables first, then the process's).
    pub(crate) fn config_context(&self) -> &config_context::ConfigContext {
        // (unit tests: the private test HOME is in place before the first context reads the process environment)
        #[cfg(test)]
        index_tests::common::prepare();
        self.inner.config.get_or_init(|| {
            // (a variable that is not text would count as unset, and the person's configuration would not be read)
            let not_text = std::cell::RefCell::new(None);
            let context = config_context::ConfigContext::from_variables(&|key| {
                let value = self.variable(key);
                if value.is_none() && self.variable_os(key).is_some() {
                    not_text.borrow_mut().get_or_insert_with(|| key.to_string());
                }
                value
            });
            match not_text.into_inner() {
                Some(name) => context.refusing(format!("the value of {name} is not UTF-8 text")),
                None => context,
            }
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

    #[cfg(feature = "command-git")]
    pub(crate) fn local_client_path(&self) -> Option<PathBuf> {
        self.inner.process.local_client().map(|c| c.executable.clone())
    }

    pub(crate) fn engine(&self) -> &native::Native {
        &self.inner.native
    }
}
