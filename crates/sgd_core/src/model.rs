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
