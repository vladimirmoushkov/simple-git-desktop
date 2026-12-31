//! The Git engine of Simple Git Desktop: it reads and writes repositories with libgit2 and our own code. No Git program is
//! looked for or started.
//!
//! This is the contract the app is built against. Every function is synchronous and may block (disk, network): call it
//! from a background executor, never on the UI thread. What it reads and writes is what the Git command named at the
//! function reads and writes (the tests compare the two); what it cannot do like Git is refused by name
//! ([`Unsupported`]), with nothing changed, and never guessed.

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
#[doc(hidden)]
#[allow(clippy::type_complexity)]
pub mod first_marks;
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
mod message_text;
mod model;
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
#[cfg(windows)]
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
mod trailer_block;
mod transport;
mod tree_deltas;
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
pub use config_context::{git_for_windows_roots, git_for_windows_roots_for};
pub use config_value::shown_address;
pub use errors::{Busy, GitError, Unsupported, busy, unsupported};
pub use file_history::{FileHistoryEntry, FileHistoryFrom, FileHistoryPage, FileHistoryPlace, FileHistoryRequest};
pub use file_text::{FILE_VIEW_LIMIT, FileText};
pub use grep::{
    BadPattern, GrepContent, GrepFile, GrepLimits, GrepLine, GrepPlace, GrepRequest, GrepSummary, GrepUnread,
    PATTERN_REFUSED, PatternKind,
};
pub use inventory::{BranchParts, BranchesRead};
pub use line_staging::{LinePick, PickedLine};
pub use model::*;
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
pub use progress::Progress;
pub use revisions::{MAXIMUM_REWRITE_DIVERGENCE, is_small_remote_rewrite};
pub use set_aside::LostFiles;
pub use settings::escape_user;
pub use settings::looks_like_commit_id;
pub use speed_up::SPEED_UP_WRITE;
pub use ssh_askpass::answer_ssh_question;
#[doc(hidden)]
pub use stamp::{file_state, index_state};
pub use startup::{StartupRead, StartupResult, start_read};
pub use stash::STASH_LIST_CHANGED;
pub use submodule_details::parse_declarations;
pub use submodule_remove::{LostWithSubmodule, StayingRepository, StaysWithSubmodule};
pub use submodules::submodule_path;
pub use sync_commits::SYNC_COMMIT_LIMIT;
pub use transport::{
    AuthenticationProfiles, GitAuthentication, GitAuthenticationKind, address_has_no_host, url_scheme_and_host,
};
pub use unpushed::UNPUSHED_COMMIT_LIMIT;
pub use write_guard::{
    NOT_YET_WITH_CONDITION, NOT_YET_WITH_GRAFTS, NOT_YET_WITH_REPLACED, NOT_YET_WITH_SHA256, PACKED_REFS_NOT_IN_ORDER,
    READ_ONLY_REFTABLE, WriteKind,
};

#[cfg(test)]
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// What reads repositories in this app, for Settings and the diagnostics: "built-in (libgit2 2.0.0)".
pub fn engine_description() -> String {
    let (major, minor, revision) = git2::Version::get().libgit2_version();
    format!("built-in (libgit2 {major}.{minor}.{revision})")
}

/// The Git of the app: the built-in engine (`Git::native`). What it cannot do yet is `Unsupported`.
/// C#: the `GitRepository` instance.
#[derive(Debug, Clone)]
pub struct Git {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    /// The variables this instance was given (`HOME`, `GIT_CONFIG_GLOBAL`, ...).
    variables: Vec<(String, String)>,
    native: native::Native,
    /// How the last status was read (see `last_status_route`).
    status_route: std::sync::Mutex<Option<&'static str>>,
    /// Write locks and the caches of the write side (`state.rs`).
    state: state::State,
    /// Where the engine reads configuration (see `config_context`).
    config: OnceLock<config_context::ConfigContext>,
    /// Sign-ins, approvals and trust decisions of the network engine (`network_auth.rs`).
    network: network_auth::NetworkSettings,
}

impl Git {
    /// The built-in Git engine: no Git program is looked for or started, ever. `variables` are the instance's own
    /// environment (`HOME`, `GIT_CONFIG_GLOBAL`, ...; the process's follow). What the engine cannot do yet fails with
    /// `Unsupported`.
    pub fn native(variables: impl IntoIterator<Item = (String, String)>) -> Git {
        native_write::flush::start();
        Git {
            inner: Arc::new(Inner {
                variables: variables.into_iter().collect(),
                native: native::Native::new(),
                status_route: Default::default(),
                state: Default::default(),
                config: OnceLock::new(),
                network: Default::default(),
            }),
        }
    }

    /// The files that configuration and attributes are read from (for tests).
    #[doc(hidden)]
    pub fn configuration_files_for_tests(&self) -> config_context::GitLocations {
        self.config_context().locations()
    }

    /// How the last status was read: `"native"` (whole) or `"incremental"` (only the paths that a watch had seen, see
    /// `status_since`). For the tests and the dump example.
    pub fn last_status_route(&self) -> Option<&'static str> {
        *self.inner.status_route.lock().unwrap()
    }

    pub(crate) fn status_was(&self, route: &'static str) {
        *self.inner.status_route.lock().unwrap() = Some(route);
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

    pub(crate) fn engine(&self) -> &native::Native {
        &self.inner.native
    }
}
