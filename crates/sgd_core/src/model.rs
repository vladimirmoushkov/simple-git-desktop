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

/// One entry of the repository's stash (`refs/stash`), newest first as `git stash list` prints it (C#: `StashEntry`).
/// Stashes belong to the repository: every worktree sees the same list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashEntry {
    /// n in `stash@{n}`.
    pub index: usize,
    /// The stash commit (its tree is the working tree's tracked files).
    pub id: String,
    /// The reflog subject as Git wrote it ("On main: message", "WIP on main: 1a2b3c4 subject").
    pub subject: String,
    /// The message after "On <branch>: ", or after "WIP on <branch>: " for an automatic one.
    pub message: String,
    /// The branch the stash was made on; None on a detached HEAD or when the subject does not say.
    pub branch: Option<String>,
    /// Git's automatic message ("WIP on <branch>: <commit> <subject>"): no message was given.
    pub is_work_in_progress: bool,
    /// When the stash was made: the stash commit's committer time in Unix seconds (C#: `DateTimeOffset`;
    /// `i64::MIN` where the time did not parse, C#'s `MinValue`).
    pub created: i64,
    /// The base commit, the index commit and, for a stash with untracked files, the untracked-files commit.
    pub parents: Vec<String>,
}

impl StashEntry {
    /// The reflog name, `stash@{n}`.
    pub fn name(&self) -> String {
        format!("stash@{{{}}}", self.index)
    }

    /// The commit HEAD was at when the stash was made.
    pub fn base_id(&self) -> &str {
        &self.parents[0]
    }

    /// The commit holding the untracked files (`stash^3`), or None when the stash has none.
    pub fn untracked_id(&self) -> Option<&str> {
        self.parents.get(2).map(String::as_str)
    }
}

/// A file of a stash: a tracked change (`stash^1` to `stash`) or an untracked file (from `stash^3`, Added).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashFile {
    pub path: String,
    pub old_path: Option<String>,
    pub code: char,
    pub is_untracked: bool,
}

/// The result of `Git::stash`: `created` is false when there was nothing to stash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashPushResult {
    pub created: bool,
    pub id: Option<String>,
}

/// The result of `Git::apply_stash`. `index_restored` is false when the stash had staged changes that could not be
/// staged again (Git applied the changes unstaged, or stopped with conflicts). `conflicts` lists the paths Git left
/// unmerged; the stash is then kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashApplyResult {
    pub index_restored: bool,
    pub conflicts: Vec<String>,
    pub dropped: bool,
}

impl StashApplyResult {
    pub fn has_conflicts(&self) -> bool {
        !self.conflicts.is_empty()
    }
}

/// How `Git::cherry_pick` applies commits: `-x` (`record_origin`, on by default), `-m <parent>` for merge commits
/// (`mainline`) and `--no-commit` (C#: `CherryPickOptions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CherryPickOptions {
    pub record_origin: bool,
    pub no_commit: bool,
    pub mainline: Option<u32>,
}

impl Default for CherryPickOptions {
    fn default() -> Self {
        CherryPickOptions { record_origin: true, no_commit: false, mainline: None }
    }
}

impl CherryPickOptions {
    /// The options as Git's arguments, in the order the app shows them: `-x -m 1 --no-commit`.
    pub fn arguments(&self) -> Vec<String> {
        let mut arguments = Vec::new();
        if self.record_origin {
            arguments.push("-x".to_string());
        }
        if let Some(parent) = self.mainline {
            arguments.push("-m".to_string());
            arguments.push(parent.to_string());
        }
        if self.no_commit {
            arguments.push("--no-commit".to_string());
        }
        arguments
    }
}

/// One line of `sequencer/todo`: the commit as Git wrote it (usually abbreviated) and its subject.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequencerStep {
    pub id: String,
    pub subject: String,
}

/// Why a cherry-pick stopped before it finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CherryPickStop {
    /// Stopped on a commit whose changes conflict (`CherryPickResult::conflicted_paths`).
    Conflicts,
    /// Stopped on a commit that became empty: its change is already on the branch. Git suggests `--skip`.
    Empty,
    /// Stopped for another reason (Git could not start the next commit, a hook refused the commit).
    Other,
}

/// A cherry-pick in progress, read from Git's state files (`CHERRY_PICK_HEAD`, `sequencer/todo`, `sequencer/head`,
/// `sequencer/opts`, `MERGE_MSG`) and, for the commits, from Git (C#: `CherryPickState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CherryPickState {
    /// The commit Git stopped on (`CHERRY_PICK_HEAD`); None when a sequence stopped without one (Git could not start
    /// the next commit, or the resolution was committed by hand).
    pub pick_head: Option<String>,
    /// The commit being picked: `CHERRY_PICK_HEAD`'s, else the first line of the todo list.
    pub current: Option<Commit>,
    /// The commits after `current` still to pick (todo order).
    pub remaining: Vec<SequencerStep>,
    /// The commits made since the sequence started (`sequencer/head..HEAD`), oldest first.
    pub applied: Vec<Commit>,
    /// Where the branch was before the sequence (`sequencer/head`): `--abort` returns there. None for a single
    /// commit, which Git picks without a sequencer.
    pub original_head: Option<String>,
    /// The message will end with "(cherry picked from commit ...)" (`-x`).
    pub record_origin: bool,
    pub mainline: Option<u32>,
    pub no_commit: bool,
}

impl CherryPickState {
    /// A sequence of several commits (Git keeps `.git/sequencer`).
    pub fn is_sequence(&self) -> bool {
        self.original_head.is_some()
    }

    /// The position of `current`, counting the commits applied so far (skipped ones are not counted).
    pub fn position(&self) -> usize {
        self.applied.len() + 1
    }

    pub fn total(&self) -> usize {
        self.applied.len() + 1 + self.remaining.len()
    }
}

/// The outcome of a cherry-pick write. `completed()`: every commit was applied and nothing is in progress. Otherwise
/// Git stopped and left `state`; `message` is what Git said (C#: `CherryPickResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CherryPickResult {
    pub state: Option<CherryPickState>,
    pub stop: Option<CherryPickStop>,
    pub conflicted_paths: Vec<String>,
    pub message: String,
    /// The commits a completed run made, oldest first (for a continue or skip, since the sequence began).
    pub created: Vec<String>,
}

impl CherryPickResult {
    pub fn completed(&self) -> bool {
        self.state.is_none()
    }

    pub(crate) fn done(message: String, created: Vec<String>) -> CherryPickResult {
        CherryPickResult { state: None, stop: None, conflicted_paths: Vec::new(), message, created }
    }
}

/// A local or remote-tracking branch and the commit it points at (the History-of selector; C#: `BranchTip`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchTip {
    pub name: String,
    pub reference: String,
    pub tip: String,
    pub is_remote: bool,
    pub worktree_path: Option<PathBuf>,
}

/// Commits of a tip that HEAD lacks (C#: `MissingCommits`). `complete` is false when the list stopped at its limit:
/// commits not in `missing` are then unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingCommits {
    pub head: String,
    pub tip: String,
    pub missing: std::collections::HashSet<String>,
    pub complete: bool,
}

impl MissingCommits {
    /// Whether `id` (any case) is among the missing commits; the set holds lowercase ids.
    pub fn contains(&self, id: &str) -> bool {
        self.missing.contains(&id.to_lowercase())
    }
}

/// The two commits a sync compares: the checkout's HEAD and its upstream (`@{upstream}`). Either is None when it does
/// not resolve: an unborn HEAD, a detached HEAD or a branch without an upstream, an upstream ref that is gone
/// (C#: `GitSyncTips`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitSyncTips {
    pub head: Option<String>,
    pub upstream: Option<String>,
}

/// One side of a sync: the commits a push sends or a pull brings, newest first (Git's default order), with subject,
/// author and date. `commits` holds at most the requested limit and `count` is the number of commits in the whole
/// range. `head` and `upstream` are the commit IDs the range was read between (the upstream is None for
/// `Git::list_unpublished_commits`, which compares HEAD with every remote-tracking branch). C#: `GitCommitRange`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitCommitRange {
    pub head: Option<String>,
    pub upstream: Option<String>,
    pub commits: Vec<Commit>,
    pub count: usize,
}

impl GitCommitRange {
    /// More commits exist than `commits` holds.
    pub fn truncated(&self) -> bool {
        self.count > self.commits.len()
    }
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
