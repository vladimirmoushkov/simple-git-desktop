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
    /// The folder is gone because a removal by this engine stopped after it deleted it: the registration holds that
    /// removal's marker, still matching its HEAD and index. Read where the worktrees are listed (on a worker); a
    /// Missing row gets "Delete" only then, and it finishes the removal.
    pub removal_pending: bool,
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
    /// The path is a submodule (a gitlink in the index or HEAD).
    pub is_submodule: bool,
    /// A submodule whose own checkout has modified or untracked files (Git's "modified content" or "untracked
    /// content"): from the status record's `<sub>` field, or from the workspace's submodule scan.
    pub changed_inside: bool,
    /// A submodule whose checked-out commit differs from the one the index records (porcelain v2's "SC..": the
    /// unstaged change Git can stage). A submodule listed only for `changed_inside` has nothing to stage here.
    pub commit_moved: bool,
    /// For a submodule: the commit HEAD records (`None` when HEAD has none).
    pub head_object: Option<String>,
    /// For a submodule: the commit the index records (`None` when the index has none).
    pub index_object: Option<String>,
}

impl Change {
    /// The unstaged side is something `git add` records: anything but a submodule whose only change is inside its own
    /// checkout (modified or untracked files there are committed in the submodule, not staged here). C#: `CanStage`.
    pub fn can_stage(&self) -> bool {
        self.is_untracked || self.is_unmerged || !self.is_submodule || self.worktree_code != 'M' || self.commit_moved
    }

    pub fn is_staged(&self) -> bool {
        !self.is_untracked && (self.index_code != '.' || self.is_unmerged)
    }
    pub fn is_unstaged(&self) -> bool {
        self.is_untracked || self.worktree_code != '.' || self.is_unmerged
    }
}

/// C#: `RepositoryStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryStatus {
    pub head: Option<String>,
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub changes: Vec<Change>,
    /// Merge, rebase, cherry-pick … in progress.
    pub operation: Option<String>,
    /// The commits the merge in progress brings in, a line of `MERGE_HEAD` each, from the same read as `operation`:
    /// what `Git::commit_as_seen` compares. Empty when `operation` is not a merge, and when the file could not be read
    /// (a commit then says what is wrong with it).
    pub merge_heads: Vec<String>,
    /// The read looked inside the submodules' checkouts, so a submodule with modified or untracked files is in
    /// `changes`. False for a workspace status that leaves that to
    /// `Git::has_changes_inside`: a submodule is then listed only when its recorded commit moved. True by default
    /// (C#: `SubmoduleContent = true`).
    pub submodule_content: bool,
    /// Paths the read could not answer exactly and left out of `changes` (an intent-to-add entry, a file a filter
    /// converts, a name that is not text): the built-in status refuses a file, never the whole checkout, because a wrong
    /// row would be acted on ("Stage all") and a missing Changes list would leave nothing to act on.
    pub unread: Vec<UnreadPath>,
    /// Why the whole status could not be read (the checkout opens, History and the branches work, and Changes shows
    /// this); `changes` is then empty. None when the status was read.
    pub refused: Option<String>,
    /// Things the read did differently from Git on purpose and says so (`status.renames=copies` pairs renames only, a
    /// submodule's `ignore=` rule is not applied): shown beside the Changes list, never as a failure.
    pub notes: Vec<String>,
}

/// A path the status could not read exactly, with the reason (see `RepositoryStatus::unread`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadPath {
    /// The path relative to the checkout, with `/` (a name that is not text shows its bytes as best it can).
    pub path: String,
    pub reason: String,
}

impl RepositoryStatus {
    /// A file is left in conflict, or the changes could not be read, so that nobody knows.
    pub fn may_have_conflicts(&self) -> bool {
        self.refused.is_some() || self.changes.iter().any(|change| change.is_unmerged)
    }
}

impl Default for RepositoryStatus {
    fn default() -> Self {
        RepositoryStatus {
            head: None,
            branch: None,
            upstream: None,
            ahead: 0,
            behind: 0,
            changes: Vec::new(),
            operation: None,
            merge_heads: Vec::new(),
            submodule_content: true,
            unread: Vec::new(),
            refused: None,
            notes: Vec::new(),
        }
    }
}

/// Where `Git::push_to_noticing` pushes a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushTarget<'a> {
    /// To the upstream; a branch without one goes under its own name to `first_remote`, which it follows from then on.
    Usual { first_remote: Option<&'a str> },
    /// To the upstream that the person was shown: the remote and the reference there. Refused when the branch follows
    /// another one by now, with nothing sent.
    Shown { remote: &'a str, reference: &'a str },
    /// Under its own name to `remote`; `follow`: the branch follows it from then on (`git push -u`).
    Named { remote: &'a str, follow: bool },
}

/// What `Git::push_plan` says about a push of a branch before it is made.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushPlan {
    /// The push must not be made without asking: the upstream is not what a person would expect from the branch's name.
    pub ask: Option<PushQuestion>,
    /// The configured remote that `branch.<name>.pushRemote` or `remote.pushDefault` names.
    pub preferred_remote: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushQuestion {
    /// The upstream: its remote and the reference it follows there.
    pub remote: String,
    pub reference: String,
    /// Where the settings send pushes, when that is another place than the upstream's remote, and whether it is a
    /// configured remote (it may be an address).
    pub settings_remote: Option<(String, bool)>,
}

/// What `Git::merge_branch` merges into the checked-out branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeSource<'a> {
    /// A local branch, by its name.
    Branch(&'a str),
    /// What a remote's branch was last fetched to (the upstream): the full name of the reference, such as
    /// `refs/remotes/origin/main`, and the commit that the person saw there. A reference that names another one now is
    /// refused.
    RemoteTracking { reference: &'a str, expected: &'a str },
}

impl<'a> From<&'a str> for MergeSource<'a> {
    fn from(branch: &'a str) -> Self {
        MergeSource::Branch(branch)
    }
}

impl<'a> From<&'a String> for MergeSource<'a> {
    fn from(branch: &'a String) -> Self {
        MergeSource::Branch(branch)
    }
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

/// The text of one line of a patch: a part of one text that the lines of a patch share, so a patch of a million lines
/// is one buffer and not a million. It reads as a `str`. A line that is kept after its patch is gone is kept as a `String`
/// (`to_string`): a `PatchText` holds the whole buffer.
#[derive(Clone)]
pub struct PatchText {
    all: std::sync::Arc<String>,
    start: usize,
    end: usize,
}

impl PatchText {
    /// The part `range` of `all`, which must lie on characters' edges.
    pub fn part(all: &std::sync::Arc<String>, range: std::ops::Range<usize>) -> PatchText {
        debug_assert!(all.get(range.clone()).is_some());
        PatchText { all: std::sync::Arc::clone(all), start: range.start, end: range.end }
    }

    pub fn as_str(&self) -> &str {
        &self.all[self.start..self.end]
    }
}

impl std::ops::Deref for PatchText {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for PatchText {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl From<String> for PatchText {
    fn from(text: String) -> PatchText {
        let end = text.len();
        PatchText { all: std::sync::Arc::new(text), start: 0, end }
    }
}

impl From<&str> for PatchText {
    fn from(text: &str) -> PatchText {
        text.to_string().into()
    }
}

impl std::fmt::Debug for PatchText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.as_str().fmt(f)
    }
}

impl std::fmt::Display for PatchText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.as_str().fmt(f)
    }
}

impl PartialEq for PatchText {
    fn eq(&self, other: &PatchText) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for PatchText {}

impl PartialEq<str> for PatchText {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for PatchText {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<String> for PatchText {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other
    }
}

/// C#: `PatchLine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchLine {
    pub text: PatchText,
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
    /// The recorded commit of a submodule changed.
    pub is_submodule: bool,
    /// A submodule that a setting (`ignore = all`, `diff.ignoreSubmodules`) hides in Git's own lists.
    pub hidden_by_git: bool,
}

/// The result of `Git::stash`: `created` is false when there was nothing to stash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashPushResult {
    pub created: bool,
    pub id: Option<String>,
    /// The untracked folders that hold a repository of their own: they are not in the stash and stay as they are, as with
    /// Git ("Ignoring path inner/").
    pub left: Vec<String>,
    /// Untracked folders with a `.git` that is no repository, such as that of a submodule or a worktree that was copied or
    /// moved: they stay as well, where Git stashes the files in them.
    pub with_a_git: Vec<String>,
}

impl StashPushResult {
    /// What the person is told about the folders that stay.
    pub fn notices(&self) -> Vec<String> {
        let folder = |path: &String| path.trim_end_matches('/').to_string();
        let own = |path| format!("{} is a repository of its own and was not stashed", folder(path));
        let damaged =
            |path| format!("{0} was not stashed: there is a .git in it that is not a working repository", folder(path));
        self.left.iter().map(own).chain(self.with_a_git.iter().map(damaged)).collect()
    }
}

/// The result of `Git::apply_stash`. `index_restored` is false when the stash had staged changes that could not be
/// staged again (Git applied the changes unstaged, or stopped with conflicts). `conflicts` lists the paths Git left
/// unmerged; the stash is then kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashApplyResult {
    pub index_restored: bool,
    pub conflicts: Vec<String>,
    pub dropped: bool,
    /// Files outside a sparse checkout that were written because their change is not staged, or left as they are, each in a
    /// sentence. (Git says nothing of the first.)
    pub notices: Vec<String>,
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
    /// HEAD's commit and its branch (None when detached), read with the state files. The files of a single pick are the
    /// same when it is aborted and picked again elsewhere.
    pub head: Option<String>,
    pub branch: Option<String>,
    /// Stands for what is staged and for the files in conflict as they were read: what Skip and Abort throw away.
    pub work: Option<crate::native_write::stand::Work>,
    /// Why the details cannot be read ("sequencer/todo cannot be read (...)"): a cherry-pick is in progress, and
    /// nothing else here says anything. Only `read_cherry_pick_for_show` sets it.
    pub unread: Option<String>,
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

/// What Skip and Abort of a cherry-pick throw away for good ([`Git::lost_with_pick`](crate::Git::lost_with_pick)).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LostWithPick {
    /// The staged files, sorted, without those in conflict and without what the stopped commit staged itself.
    pub staged: Vec<String>,
    /// The files in conflict that are neither what the cherry-pick left there nor what HEAD has.
    pub in_conflict: Vec<String>,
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
    /// The files that could not be handled and were left as they are, each in a sentence (`message` has them too). Git prints
    /// a warning for each.
    pub notices: Vec<String>,
}

impl CherryPickResult {
    /// Nothing is left to do. (One commit picked without committing leaves no cherry-pick in progress at a conflict, but a
    /// stop.)
    pub fn completed(&self) -> bool {
        self.state.is_none() && self.stop.is_none()
    }

    pub(crate) fn done(message: String, created: Vec<String>) -> CherryPickResult {
        CherryPickResult {
            state: None,
            stop: None,
            conflicted_paths: Vec::new(),
            message,
            created,
            notices: Vec::new(),
        }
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
    /// How much of the history is here (Git's file `shallow`): a fetch can bring the rest without moving a reference. No
    /// component of [`RepositoryChanges`] tells it.
    pub shallow: i64,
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
    /// The entry of `branches` that HEAD of this checkout leads to, by its name there. HEAD itself, and so
    /// `RepositoryStatus::branch`, can have other capitals. None for a detached HEAD, and for a branch without a commit.
    pub current: Option<String>,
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
    /// Its folder is reached through a link: it is left alone, and shown as not initialized.
    pub linked: bool,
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

/// What Repository settings shows about refreshing (design note `speedup-native`, 4):
/// whether the app's own watcher can serve the checkout, and Git's own speed-ups an earlier version or the user's Git
/// left on in the repository's configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NativeRefreshState {
    /// The working folder is on a network drive or share: every refresh reads it in full.
    pub network_drive: bool,
    /// `core.fsmonitor` is true in the repository's own configuration (Git's file monitor; a hook is not counted).
    pub git_file_monitor: bool,
    /// `core.untrackedCache` is true there.
    pub git_untracked_cache: bool,
}
