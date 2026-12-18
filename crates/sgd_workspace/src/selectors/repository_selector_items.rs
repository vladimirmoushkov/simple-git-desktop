//! Port of `Selectors/RepositorySelectorItems.cs`: the rows of the repository, worktree and branch selectors.

use std::path::Path;

use sgd_core::{BranchReference, BranchTracking, Worktree};

use super::selector_item::SelectorItem;
use crate::header::{WorktreeRules, n0};
use crate::settings::{PathKeys, RecentRepository};
use crate::workflow::display;

/// A registered repository: alias or folder name, then the main checkout path. `open_path` is the remembered checkout
/// if it exists, else the main path (R32 rule); it is decided off the UI thread when the rows are read (`check`). A
/// repository whose folders are all gone shows a Missing tag and cannot be opened. C#: `RepositoryItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryItem {
    pub item: SelectorItem,
    pub entry: RecentRepository,
    /// The checkout to open.
    pub open_path: String,
    pub is_missing: bool,
    /// A submodule of the repository above it: its path, "submodule", and its state as a tag ("moved +3").
    pub is_submodule: bool,
}

impl RepositoryItem {
    pub fn new(
        entry: RecentRepository,
        is_current: bool,
        open_path: Option<String>,
        is_missing: bool,
        detail: Option<String>,
    ) -> Self {
        // Shown with the platform's separator, whatever the settings file holds (C:/Users/orchard on Windows).
        let path = PathKeys::normalize(&entry.main_path);
        let mut item = SelectorItem::new(entry.common_directory.clone(), entry.caption(), detail, Some(path.clone()));
        item.is_current = is_current;
        item.is_enabled = !is_missing;
        item.tags = if is_missing {
            vec!["Missing".into()]
        } else if is_current {
            vec!["Open".into()]
        } else {
            Vec::new()
        };
        item.tooltip = Some(if is_missing { format!("Missing: {path}") } else { path });
        let open_path = open_path.unwrap_or_else(|| entry.checkout_path.clone());
        Self { item, entry, open_path, is_missing, is_submodule: false }
    }

    /// A submodule row nested under its superproject: the path as its title, "submodule" after it, the state tag; an
    /// uninitialized one stays visible but cannot be opened.
    pub fn submodule(
        path: &str,
        directory: &str,
        key: &str,
        state: Option<&str>,
        initialized: bool,
        is_current: bool,
    ) -> Self {
        let entry = RecentRepository::new(key, directory, directory, Some(path));
        let mut this = Self::new(entry, is_current, Some(directory.to_string()), false, Some("submodule".into()));
        this.is_submodule = true;
        this.item.is_nested = true;
        this.item.is_enabled = initialized;
        this.item.tags = state
            .filter(|state| !state.is_empty())
            .map(str::to_string)
            .into_iter()
            .chain(is_current.then(|| "Open".to_string()))
            .collect();
        this.item.tooltip = Some(if initialized {
            directory.to_string()
        } else {
            format!("Not initialized: {directory}\nInitialize it from the Submodules list.")
        });
        this
    }

    /// Checks which folder exists (disk access: call off the UI thread).
    pub fn check(entry: RecentRepository, is_current: bool) -> Self {
        let open = if Path::new(&entry.checkout_path).is_dir() {
            Some(entry.checkout_path.clone())
        } else if Path::new(&entry.main_path).is_dir() {
            Some(entry.main_path.clone())
        } else {
            None
        };
        let missing = open.is_none() && !is_current;
        let open_path = open.unwrap_or_else(|| entry.checkout_path.clone());
        Self::new(entry, is_current, Some(open_path), missing, None)
    }
}

impl AsRef<SelectorItem> for RepositoryItem {
    fn as_ref(&self) -> &SelectorItem {
        &self.item
    }
}

/// A worktree: folder name and branch or detached commit, then the path, with Main, Bare, Locked and Missing tags.
/// C#: `WorktreeItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeItem {
    pub item: SelectorItem,
    pub tree: Worktree,
}

impl WorktreeItem {
    pub fn new(tree: Worktree, is_current: bool) -> Self {
        let path = display(&tree.path);
        let mut item = SelectorItem::new(path.clone(), tree.name(), Self::describe(&tree), Some(path.clone()));
        item.is_current = is_current;
        item.is_enabled = !tree.is_prunable;
        let mut tags = Vec::with_capacity(3);
        if tree.is_main {
            tags.push("Main".to_string());
        }
        if tree.is_bare {
            tags.push("Bare".to_string());
        }
        if tree.is_locked {
            tags.push("Locked".to_string());
        }
        if tree.is_prunable {
            tags.push("Missing".to_string());
        }
        item.tags = tags;
        item.tooltip = Some(if tree.is_prunable && tree.removal_pending {
            "A removal of this worktree stopped partway; Delete finishes it.".to_string()
        } else if tree.is_prunable {
            format!("Missing: {}", tree.prune_reason.clone().unwrap_or_else(|| path.clone()))
        } else if let (true, Some(reason)) = (tree.is_locked, tree.lock_reason.as_deref().filter(|r| !r.is_empty())) {
            format!("Locked: {reason}\n{path}")
        } else {
            path
        });
        Self { item, tree }
    }

    /// Lock, move and delete apply to linked worktrees only.
    pub fn is_linked(&self) -> bool {
        WorktreeRules::is_linked(&self.tree)
    }

    fn describe(tree: &Worktree) -> Option<String> {
        if tree.is_bare {
            return Some("bare repository".into());
        }
        match &tree.head {
            Some(head) if tree.is_detached && head.len() >= 8 => Some(format!("{} (detached)", &head[..8])),
            _ => tree.branch.clone(),
        }
    }
}

impl AsRef<SelectorItem> for WorktreeItem {
    fn as_ref(&self) -> &SelectorItem {
        &self.item
    }
}

/// A local branch: name with its upstream and ahead/behind counts, then the worktree that has it checked out.
/// Choosing a branch checked out in another worktree opens that worktree instead of switching (R32 routing).
/// C#: `BranchItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchItem {
    pub item: SelectorItem,
    pub branch: BranchReference,
    pub tracking: Option<BranchTracking>,
}

impl BranchItem {
    pub fn new(
        branch: BranchReference,
        is_current: bool,
        current_worktree: Option<&str>,
        tracking: Option<BranchTracking>,
    ) -> Self {
        let worktree_path = branch.worktree_path.as_deref().map(display);
        let mut item = SelectorItem::new(
            branch.name.clone(),
            branch.name.clone(),
            Self::describe_tracking(&branch.name, tracking.as_ref()),
            Self::describe_worktree(worktree_path.as_deref(), is_current, current_worktree),
        );
        item.is_current = is_current;
        item.tags = if is_current { vec!["Current".into()] } else { Vec::new() };
        let mut lines = vec![branch.name.clone()];
        if let Some(tracking) = &tracking {
            lines.push(if tracking.is_gone() {
                format!("Upstream {} is gone", tracking.upstream)
            } else {
                format!(
                    "{} ahead · {} behind {} at last fetch",
                    n0(tracking.ahead.unwrap_or(0)),
                    n0(tracking.behind.unwrap_or(0)),
                    tracking.upstream
                )
            });
        }
        if let Some(path) = &worktree_path {
            lines.push(format!("Checked out in {path}"));
        }
        item.tooltip = Some(lines.join("\n"));
        Self { item, branch, tracking }
    }

    /// The path of the worktree that has the branch checked out.
    pub fn worktree_path(&self) -> Option<String> {
        self.branch.worktree_path.as_deref().map(display)
    }

    /// Checked out in another worktree: choosing it opens that worktree instead of switching.
    pub fn is_checked_out_elsewhere(&self, current_checkout: Option<&str>) -> bool {
        self.worktree_path().is_some_and(|path| !PathKeys::same(Some(&path), current_checkout))
    }

    /// "origin ↑1 ↓2" when the upstream has the same name on its remote, else "origin/other ↑1"; "origin/old (gone)";
    /// `None` without an upstream. Short, so the counts stay visible in a narrow flyout.
    fn describe_tracking(name: &str, tracking: Option<&BranchTracking>) -> Option<String> {
        let tracking = tracking?;
        if tracking.is_gone() {
            return Some(format!("{} (gone)", tracking.upstream));
        }
        let suffix = format!("/{name}");
        let upstream = match tracking.upstream.strip_suffix(&suffix) {
            Some(remote) if tracking.upstream.len() > name.len() + 1 => remote,
            _ => tracking.upstream.as_str(),
        };
        let (ahead, behind) = (tracking.ahead.unwrap_or(0), tracking.behind.unwrap_or(0));
        let counts = match (ahead > 0, behind > 0) {
            (true, true) => format!(" ↑{} ↓{}", n0(ahead), n0(behind)),
            (true, false) => format!(" ↑{}", n0(ahead)),
            (false, true) => format!(" ↓{}", n0(behind)),
            _ => String::new(),
        };
        Some(format!("{upstream}{counts}"))
    }

    fn describe_worktree(path: Option<&str>, is_current: bool, current_worktree: Option<&str>) -> Option<String> {
        let path = path?;
        if is_current || PathKeys::same(Some(path), current_worktree) {
            return None;
        }
        let trimmed = path.trim_end_matches(['/', '\\']);
        let name = trimmed.rsplit(['/', '\\']).next().unwrap_or("");
        Some(format!("Checked out in {}", if name.is_empty() { path } else { name }))
    }
}

impl AsRef<SelectorItem> for BranchItem {
    fn as_ref(&self) -> &SelectorItem {
        &self.item
    }
}
