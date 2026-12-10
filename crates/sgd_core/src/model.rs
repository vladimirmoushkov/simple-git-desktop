//! Records mirroring `src/SimpleGit.Core/GitModels.cs`. Field meanings follow the C# records.

use std::path::PathBuf;

/// C#: `RepositoryLocation`. `command_directory` is the folder Git runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryLocation {
    pub common_directory: PathBuf,
    pub git_directory: PathBuf,
    pub worktree_path: Option<PathBuf>,
    pub is_bare: bool,
}

impl RepositoryLocation {
    pub fn command_directory(&self) -> &PathBuf {
        self.worktree_path.as_ref().unwrap_or(&self.git_directory)
    }
}

/// C#: `Worktree`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub is_main: bool,
    pub is_bare: bool,
    pub is_detached: bool,
    pub is_locked: bool,
    pub lock_reason: Option<String>,
    pub is_prunable: bool,
    pub prune_reason: Option<String>,
}

impl Worktree {
    /// The folder name, as the selector shows it.
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }
}

/// C#: `Change`. Codes are porcelain v2 letters ('.' = unchanged).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub old_path: Option<String>,
    pub index_code: char,
    pub worktree_code: char,
    pub is_untracked: bool,
    pub is_unmerged: bool,
    pub is_submodule: bool,
}

impl Change {
    pub fn is_staged(&self) -> bool {
        !self.is_untracked && (self.index_code != '.' || self.is_unmerged)
    }
    pub fn is_unstaged(&self) -> bool {
        self.is_untracked || self.worktree_code != '.' || self.is_unmerged
    }
}

/// C#: `RepositoryStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RepositoryStatus {
    pub head: Option<String>,
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub changes: Vec<Change>,
    /// Merge, rebase, cherry-pick … in progress.
    pub operation: Option<String>,
}

/// C#: `BranchReference`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchReference {
    pub name: String,
    pub worktree_path: Option<PathBuf>,
}

/// C#: `Commit`. `date` is Git's `%aI` (ISO 8601 with offset).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub parents: Vec<String>,
    pub author: String,
    pub date: String,
    pub subject: String,
}

impl Commit {
    pub fn short_id(&self) -> &str {
        &self.id[..self.id.len().min(8)]
    }
}

/// C#: `CommitFile` (`code` is the diff-tree status letter).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitFile {
    pub path: String,
    pub old_path: Option<String>,
    pub code: char,
}

/// C#: `DiffKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiffKind {
    Worktree,
    Index,
    Untracked,
    Commit,
    Conflict,
}

/// C#: `DiffRequest`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DiffRequest {
    pub directory: PathBuf,
    pub path: String,
    pub old_path: Option<String>,
    pub kind: DiffKind,
    pub commit: Option<String>,
    pub parent: Option<String>,
    pub ignore_whitespace: bool,
    pub full_context: bool,
}

/// C#: `PatchLineKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchLineKind {
    Plain,
    Header,
    Hunk,
    Added,
    Removed,
    Context,
}

/// C#: `PatchLine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchLine {
    pub text: String,
    pub kind: PatchLineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
}

/// C#: `StreamPage<T>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamPage<T> {
    pub number: usize,
    pub items: Vec<T>,
    pub has_next: bool,
}

/// One `stash@{n}` entry. `branch` is the branch it was made on, when Git's message names one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashEntry {
    pub index: usize,
    pub id: String,
    pub message: String,
    pub branch: Option<String>,
    pub date: String,
}

/// The configured author identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub name: String,
    pub email: String,
}

impl Identity {
    /// C#: `GitIdentity.IsComplete`: both parts are present and not blank.
    pub fn is_complete(&self) -> bool {
        !self.name.trim().is_empty() && !self.email.trim().is_empty()
    }
}

/// C#: `ConfiguredGitAuthor`: the configured identity with the configuration scope each part comes from
/// ("global", "local", ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguredAuthor {
    pub identity: Identity,
    pub email_scope: Option<String>,
    pub name_scope: Option<String>,
}

/// C#: `GitRemote`: a remote's name, its URL without credentials, and the account named in an HTTP(S) URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub url: String,
    pub account: String,
}

/// C#: `RemoteRewrite`: a prepared force-with-lease push of a rewritten branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRewrite {
    pub branch: String,
    pub local_commit: String,
    pub remote: String,
    pub remote_ref: String,
    pub expected_remote_commit: String,
    pub push_url: String,
}

/// C#: `UndoCommitResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoCommitResult {
    pub message: String,
    pub staged: bool,
}

/// C#: `ConflictSide`: this checkout's version (HEAD, "ours") or the commit being merged or picked ("theirs").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictSide {
    Ours,
    Theirs,
}

/// C#: `GitUnpushedCommits`. `ids` are in Git's output order and hold at most the requested limit; `truncated` says
/// that more exist.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnpushedCommits {
    pub ids: Vec<String>,
    pub truncated: bool,
}

/// C#: `GitRepositoryChanges` (a flags enum): what changed between two stamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RepositoryChanges(pub u32);

impl RepositoryChanges {
    pub const NONE: RepositoryChanges = RepositoryChanges(0);
    /// The checkout's HEAD file (branch switch, detach, commit on a detached HEAD).
    pub const HEAD: RepositoryChanges = RepositoryChanges(1);
    /// The checkout's index (stage, unstage, commit, checkout).
    pub const INDEX: RepositoryChanges = RepositoryChanges(2);
    /// Loose or packed references of the repository and the checkout (commits, branches, fetch, tags).
    pub const REFERENCES: RepositoryChanges = RepositoryChanges(4);
    /// Repository, worktree, global or system configuration (remotes, upstreams) and their literal includes.
    pub const CONFIGURATION: RepositoryChanges = RepositoryChanges(8);
    /// Worktree metadata: added, moved, removed, locked or unlocked worktrees and every worktree's HEAD.
    pub const WORKTREES: RepositoryChanges = RepositoryChanges(16);
    /// FETCH_HEAD (a fetch ran, even if it changed no reference).
    pub const FETCH_HEAD: RepositoryChanges = RepositoryChanges(32);
    pub const ALL: RepositoryChanges = RepositoryChanges(63);
    /// The changes that can alter branches, worktrees or remotes (`RepositoryInventory`).
    pub const INVENTORY: RepositoryChanges = RepositoryChanges(4 | 8 | 16);

    /// C#: `HasFlag`: every flag of `flag` is set.
    pub fn has(self, flag: RepositoryChanges) -> bool {
        self.0 & flag.0 == flag.0
    }

    /// True when any flag of `mask` is set (`(changes & mask) != 0`).
    pub fn intersects(self, mask: RepositoryChanges) -> bool {
        self.0 & mask.0 != 0
    }
}

impl std::ops::BitOr for RepositoryChanges {
    type Output = RepositoryChanges;
    fn bitor(self, other: RepositoryChanges) -> RepositoryChanges {
        RepositoryChanges(self.0 | other.0)
    }
}

/// C#: `GitRepositoryStamp`: a file system fingerprint of a repository (sizes and write times only, no content and no
/// Git process). Equal stamps mean Git's answer for the corresponding reads cannot have changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepositoryStamp {
    pub head: i64,
    pub index: i64,
    pub references: i64,
    pub configuration: i64,
    pub worktrees: i64,
    pub fetch_head: i64,
}

impl RepositoryStamp {
    /// The components that differ from `previous` (everything when there is none).
    pub fn compare_to(&self, previous: Option<&RepositoryStamp>) -> RepositoryChanges {
        let Some(previous) = previous else { return RepositoryChanges::ALL };
        let mut changes = RepositoryChanges::NONE;
        if self.head != previous.head {
            changes = changes | RepositoryChanges::HEAD;
        }
        if self.index != previous.index {
            changes = changes | RepositoryChanges::INDEX;
        }
        if self.references != previous.references {
            changes = changes | RepositoryChanges::REFERENCES;
        }
        if self.configuration != previous.configuration {
            changes = changes | RepositoryChanges::CONFIGURATION;
        }
        if self.worktrees != previous.worktrees {
            changes = changes | RepositoryChanges::WORKTREES;
        }
        if self.fetch_head != previous.fetch_head {
            changes = changes | RepositoryChanges::FETCH_HEAD;
        }
        changes
    }
}

/// C#: `GitRepositoryInventory`: branches, worktrees and remotes as `branches`, `worktrees` and `remotes` return them.
/// The vectors are shared, so a reused inventory is the same allocation (`Arc::ptr_eq`).
#[derive(Debug, Clone)]
pub struct RepositoryInventory {
    pub branches: std::sync::Arc<Vec<BranchReference>>,
    pub worktrees: std::sync::Arc<Vec<Worktree>>,
    pub remotes: std::sync::Arc<Vec<String>>,
    pub stamp: RepositoryStamp,
}

/// An initialized submodule of a checkout: its path in the superproject (with '/'), its folder, its own Git
/// directory, and a stamp of the files a commit, a stage or a branch switch inside it changes (its index, HEAD and
/// references). Edits to its working files do not change the stamp. C#: `SubmoduleCheckout`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmoduleCheckout {
    pub path: String,
    pub directory: PathBuf,
    pub git_directory: PathBuf,
    pub stamp: String,
}

/// A submodule of a checkout as its index records it (a gitlink), and what its own checkout holds, read from files.
/// `recorded` is the commit the superproject's index records; `git_directory` is `None` while it is not initialized
/// (its folder has no `.git`); `head` is the commit its HEAD names and `branch` its branch (`None` when detached),
/// both `None` when HEAD cannot be read from files (an unborn branch, the reftable format); `stamp` is
/// `SubmoduleCheckout::stamp`. C#: `SubmoduleEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmoduleEntry {
    pub path: String,
    pub recorded: String,
    pub directory: PathBuf,
    pub git_directory: Option<PathBuf>,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub stamp: Option<String>,
}

impl SubmoduleEntry {
    pub fn is_initialized(&self) -> bool {
        self.git_directory.is_some()
    }

    /// The folder name ("lint" for "tools/lint").
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// The submodule's checkout, for the status read inside it; `None` while it is not initialized.
    pub fn checkout(&self) -> Option<SubmoduleCheckout> {
        self.git_directory.as_ref().map(|git_directory| SubmoduleCheckout {
            path: self.path.clone(),
            directory: self.directory.clone(),
            git_directory: git_directory.clone(),
            stamp: self.stamp.clone().unwrap_or_default(),
        })
    }
}

/// A submodule as `.gitmodules` declares it: its name, path, URL and the branch `--remote` follows (`None`: the
/// remote's HEAD). C#: `SubmoduleDeclaration`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmoduleDeclaration {
    pub name: String,
    pub path: String,
    pub url: Option<String>,
    pub branch: Option<String>,
}

/// Two commits of a submodule compared: `from` (what the superproject records) and `to` (what is checked out, or
/// staged), each `None` when that commit is not in the submodule's repository (`from_missing`, `to_missing`: not
/// fetched there). `ahead` counts the commits only `to` has, `behind` those only `from` has, with up to the requested
/// number of each, newest first. `to_on_remote`: some remote-tracking branch of the submodule contains `to` (`None`
/// when not read). C#: `SubmoduleCommits`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmoduleCommits {
    pub from: Option<Commit>,
    pub to: Option<Commit>,
    pub ahead: usize,
    pub behind: usize,
    pub ahead_commits: Vec<Commit>,
    pub behind_commits: Vec<Commit>,
    pub from_missing: bool,
    pub to_missing: bool,
    pub to_on_remote: Option<bool>,
}

impl SubmoduleCommits {
    pub fn is_comparable(&self) -> bool {
        !self.from_missing && !self.to_missing
    }
}

/// Where a checkout sits inside a superproject: the superproject's working tree and the submodule's path in it
/// ('/'). C#: `SuperprojectLink`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuperprojectLink {
    pub worktree: PathBuf,
    pub path: String,
}

impl SuperprojectLink {
    /// The superproject's folder name (its whole path when that has none).
    pub fn name(&self) -> String {
        let text = self.worktree.to_string_lossy();
        let separators = ['\\', '/'];
        let trimmed = text.trim_end_matches(separators);
        match trimmed.rsplit(separators).next() {
            Some(name) if !name.is_empty() => name.to_string(),
            _ => text.into_owned(),
        }
    }
}

/// Git's speed-ups for large working trees, as one checkout's local configuration has them: the built-in file monitor
/// (`core.fsmonitor=true`, a daemon per worktree; Windows and macOS, Git 2.37 or later, not on a network drive) and
/// the untracked cache (`core.untrackedCache=true`). C#: `GitSpeedUpState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitSpeedUpState {
    /// Git's file monitor can run for this working tree.
    pub file_monitor_supported: bool,
    /// Why it cannot (`None` when it can).
    pub file_monitor_unavailable: Option<String>,
    /// `core.fsmonitor` is true in the local configuration.
    pub file_monitor_on: bool,
    /// `core.fsmonitor` names a hook (for example Watchman): left as it is.
    pub custom_file_monitor: bool,
    /// `core.untrackedCache` is true in the local configuration.
    pub untracked_cache_on: bool,
}

impl GitSpeedUpState {
    /// Everything the speed-up controls is on: the untracked cache, and a file monitor where one can run.
    pub fn is_on(&self) -> bool {
        self.untracked_cache_on && (self.file_monitor_on || self.custom_file_monitor || !self.file_monitor_supported)
    }
}

/// What `apply_speed_up` turned on. C#: `GitSpeedUpResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitSpeedUpResult {
    /// The file monitor is on (set now, already set, or a hook the user configured).
    pub file_monitor: bool,
    /// The untracked cache is on.
    pub untracked_cache: bool,
    /// Initialized submodules that got the same settings.
    pub submodules: usize,
}
