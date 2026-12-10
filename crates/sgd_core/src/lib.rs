//! Git access for Simple Git Desktop: process runner and read-only queries, ported from `src/SimpleGit.Core`.
//!
//! This is the contract the app is built against. Every function is synchronous and may block (Git processes,
//! libgit2, disk): call it from a background executor, never on the UI thread. Behaviour must match the C# Core
//! (same Git commands, options, environment and parsing) so both apps read the same thing.

mod model;
pub use model::*;

use anyhow::Result;
use std::path::Path;
use std::sync::Arc;

/// A located Git executable. C#: `GitRepository.FindGit()` + the `GitRepository` instance.
#[derive(Debug, Clone)]
pub struct Git {
    pub executable: Arc<std::path::PathBuf>,
}

impl Git {
    /// Finds Git like `GitRepository.FindGit` (PATH, then the usual install folders; on Windows skips the
    /// `cmd\git.exe` wrapper for the real `mingw64\bin\git.exe`).
    pub fn find() -> Result<Git> {
        todo!("port GitRepository.FindGit")
    }

    /// C#: `GitRepository.OpenAsync` (rev-parse) → the checkout's location.
    pub fn open(&self, path: &Path) -> Result<RepositoryLocation> {
        let _ = path;
        todo!("port OpenAsync")
    }

    /// C#: `ReadWorkspaceStatusAsync` (porcelain v2 with branch headers; the libgit2 route when the index has at
    /// most 12,000 entries, with RouteSelector's rules). `Change` order is Git's.
    pub fn status(&self, location: &RepositoryLocation) -> Result<RepositoryStatus> {
        let _ = location;
        todo!("port ReadWorkspaceStatusAsync")
    }

    /// Worktrees for the worktree selector. C#: `ListWorktreesAsync` (`worktree list --porcelain`).
    pub fn worktrees(&self, location: &RepositoryLocation) -> Result<Vec<Worktree>> {
        let _ = location;
        todo!("port ListWorktreesAsync")
    }

    /// Local branches for the branch selector, with the worktree that has each checked out.
    /// C#: `ListBranchesAsync` / `BranchReference`.
    pub fn branches(&self, location: &RepositoryLocation) -> Result<Vec<BranchReference>> {
        let _ = location;
        todo!("port the branch list")
    }

    /// One page of History from `tip` (page 0 = newest). C#: `OpenHistory(location, tip, 200).ReadPageAsync(page)`;
    /// the first 256 commits come from libgit2 like the C# native route, later pages from `git log`.
    pub fn history_page(&self, location: &RepositoryLocation, tip: &str, page: usize, page_size: usize) -> Result<StreamPage<Commit>> {
        let _ = (location, tip, page, page_size);
        todo!("port OpenHistory/ReadPageAsync")
    }

    /// Files changed by `commit` against `parent` (None = first parent). C#: `ListCommitFilesAsync`.
    pub fn commit_files(&self, location: &RepositoryLocation, commit: &str, parent: Option<&str>) -> Result<Vec<CommitFile>> {
        let _ = (location, commit, parent);
        todo!("port ListCommitFilesAsync")
    }

    /// The patch for one file, complete (no line limit). C#: `ReadPreviewDiffLinesAsync(location, request,
    /// PatchReadOptions.Complete)`, byte-identical to Git's output (`GitPatchFormat`).
    pub fn patch(&self, location: &RepositoryLocation, request: &DiffRequest) -> Result<Vec<PatchLine>> {
        let _ = (location, request);
        todo!("port ReadPreviewDiffLinesAsync")
    }

    /// Stash entries, newest first, for the Stashes row. C#: the read part of `GitRepository.Stash.cs`.
    pub fn stashes(&self, location: &RepositoryLocation) -> Result<Vec<StashEntry>> {
        let _ = location;
        todo!("port the stash list")
    }

    /// `user.name` / `user.email` as Git resolves them for this checkout (the composer's identity).
    pub fn identity(&self, location: &RepositoryLocation) -> Result<Option<Identity>> {
        let _ = location;
        todo!("read the identity")
    }

    /// Full text of one side for syntax colouring (None when binary or over the limits). C#: `ReadDiffSideAsync`.
    pub fn side_text(&self, location: &RepositoryLocation, request: &DiffRequest, new_side: bool) -> Result<Option<String>> {
        let _ = (location, request, new_side);
        todo!("port ReadDiffSideAsync")
    }
}
