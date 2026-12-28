//! Port of `Shell/TitleBarViewModel.cs`: the repository, worktree and branch chips' texts and tooltips, the three
//! selectors (`SelectorViewModel`) with their rows, the sync button and its commits card (`SyncViewModel`,
//! `SyncCardViewModel`), the repository's remotes, the repository registry rows and `HeaderActions`
//! (`attach_actions`, C#: `AttachActions`).
//!
//! Deviations:
//! - Besides the selectors' own rows (read through `HeaderCache` when a flyout opens, as C# does) the title bar still
//!   reads the worktrees and branches after every open and refresh (as the proof of concept did: `worktrees()` and
//!   `branches()`), so a view can draw them in its first frame.
//! - The repository flyout nests the open repository's submodules under its row (from `SubmodulesWorkflow`), or in a
//!   submodule the open one and its siblings (read from the superproject's files on the flyout's worker).
//! - The three selectors are entities; `TitleSelectors` is the handle `HeaderActions` uses to close flyouts and
//!   invalidate rows (C#: `CloseFlyouts`, `InvalidateLists`).
//! - `RepositoryRemoved` is an event (`TitleBarEvent`).

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::anyhow;
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, SharedString, Task};
use sgd_core::{BranchReference, RepositoryStamp, SubmoduleEntry, Worktree};

use super::{SyncCardViewModel, SyncViewModel};
use crate::commands::{CommandRegistry, repository_commands};
use crate::dialogs::DialogService;
use crate::header::{
    HeaderActions, HeaderCache, HeaderDeps, HeaderHooks, RowTarget, SyncState, WorktreeRules, operation_line,
};
use crate::operations::{Beside, OperationTracker};
use crate::platform::{FilePicker, OsFamily};
use crate::selectors::{
    BranchItem, Job, RepositoryItem, SelectorEvent, SelectorSource, SelectorViewModel, WorktreeItem,
};
use crate::settings::{PathKeys, RecentRepository, SettingsStore};
use crate::workflow::{WorkspaceController, WorkspaceEvent, WorkspaceSession};

/// The texts the chips show (compared to decide whether to notify).
#[derive(Debug, Clone, PartialEq, Default)]
struct Texts {
    repository: SharedString,
    /// For an open submodule, its superproject before its name in the chip ("platform ›", muted); else empty.
    repository_parent: SharedString,
    repository_tooltip: SharedString,
    worktree: SharedString,
    worktree_tooltip: SharedString,
    branch: SharedString,
    branch_tooltip: SharedString,
    show_branch: bool,
}

/// A repository was removed from the list (UI thread, common directory). Its registry entry, saved identity and saved
/// authentication are already gone; owners of per-repository memory (the composer's draft) drop theirs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TitleBarEvent {
    RepositoryRemoved(String),
}

/// The three selectors of the title bar.
#[derive(Clone)]
pub struct TitleSelectors {
    pub repositories: Entity<SelectorViewModel<RepositoryItem>>,
    pub worktrees: Entity<SelectorViewModel<WorktreeItem>>,
    pub branches: Entity<SelectorViewModel<BranchItem>>,
}

impl TitleSelectors {
    /// Closes whichever selector flyout is open (an action is about to show a dialog).
    pub fn close_flyouts(&self, cx: &mut App) {
        self.repositories.update(cx, |selector, cx| selector.request_close(cx));
        self.worktrees.update(cx, |selector, cx| selector.request_close(cx));
        self.branches.update(cx, |selector, cx| selector.request_close(cx));
    }

    /// A write changed refs or worktrees: cached rows are re-read (now if a flyout is open).
    pub fn invalidate_lists(&self, cx: &mut App) {
        SelectorViewModel::refresh(&self.worktrees, cx);
        SelectorViewModel::refresh(&self.branches, cx);
    }
}

/// C#: `TitleBarViewModel`.
pub struct TitleBarViewModel {
    workspace: Entity<WorkspaceController>,
    commands: Entity<CommandRegistry>,
    operations: Entity<OperationTracker>,
    settings: Entity<SettingsStore>,
    texts: Texts,
    worktrees: Arc<Vec<Worktree>>,
    branches: Arc<Vec<BranchReference>>,
    reading: bool,
    read_task: Option<Task<()>>,
    selectors: TitleSelectors,
    sync: SyncViewModel,
    sync_card: Entity<SyncCardViewModel>,
    cache: Arc<HeaderCache>,
    actions: Option<Entity<HeaderActions>>,
    registry_rows: Vec<Arc<RepositoryItem>>,
    seen_session: Option<Rc<WorkspaceSession>>,
    cached_common_directory: Option<String>,
    remote_task: Option<Task<()>>,
    remote_ticket: u64,
    _subscriptions: Vec<gpui::Subscription>,
}

impl EventEmitter<TitleBarEvent> for TitleBarViewModel {}

/// The worktrees whose making was stopped. (What removals left in the Git folder is no row of this list.)
fn unfinished_worktrees(
    git: &sgd_core::Git,
    location: &sgd_core::RepositoryLocation,
) -> Vec<sgd_core::HalfMadeWorktree> {
    let mut found = git.half_made_worktrees(location).unwrap_or_default();
    // (what a finished removal left is deleted by the next one, without a word)
    found.retain(|one| one.kind != sgd_core::HalfMadeKind::Leftover);
    found
}

impl TitleBarViewModel {
    pub fn new(
        workspace: Entity<WorkspaceController>,
        commands: Entity<CommandRegistry>,
        operations: Entity<OperationTracker>,
        settings: Entity<SettingsStore>,
        cx: &mut Context<Self>,
    ) -> Self {
        let cache = HeaderCache::new();
        let sync = SyncViewModel::new();
        let sync_card = {
            let workspace = workspace.clone();
            cx.new(|_| SyncCardViewModel::new(workspace, None))
        };
        let selectors = Self::create_selectors(&workspace, &commands, &settings, &cache, cx);
        // A list that a busy repository did not give is read again like the header's own lists.
        let busy_rows = |this: &mut Self, event: &SelectorEvent, cx: &mut Context<Self>| {
            if *event == SelectorEvent::ReadBusy {
                this.workspace.update(cx, |workspace, cx| workspace.lists_read(true, cx));
            }
        };
        let subscriptions = vec![
            cx.subscribe(&selectors.worktrees, move |this, _, event, cx| busy_rows(this, event, cx)),
            cx.subscribe(&selectors.branches, move |this, _, event, cx| busy_rows(this, event, cx)),
            cx.observe(&workspace, |this, _, cx| this.update(cx)),
            cx.observe(&operations, |_, _, cx| cx.notify()),
            cx.subscribe(&workspace, |this, workspace, event: &WorkspaceEvent, cx| match event {
                WorkspaceEvent::Opened => {
                    this.clear_lists(cx);
                    if let Some(session) = workspace.read(cx).session().cloned() {
                        this.read_lists(session, cx);
                    }
                }
                WorkspaceEvent::Refreshed { .. } => {
                    this.sync_card.update(cx, |card, cx| card.read_again_if_busy(cx));
                    if let Some(session) = workspace.read(cx).session().cloned() {
                        // (a refresh that changes nothing does not tell the observers: remotes that could not be
                        // read yet are asked for here)
                        if this.remotes(cx).is_none() {
                            this.read_remotes(Some(session.clone()), false, cx);
                        }
                        this.read_lists(session, cx);
                    }
                }
                _ => {}
            }),
        ];
        let handler = SyncViewModel::primary_handler(sync.cell());
        commands.update(cx, |commands, cx| commands.set_handler(repository_commands::SYNC_PRIMARY, handler, cx));
        let mut this = TitleBarViewModel {
            workspace,
            commands,
            operations,
            settings,
            texts: Texts::default(),
            worktrees: Arc::default(),
            branches: Arc::default(),
            reading: false,
            read_task: None,
            selectors,
            sync,
            sync_card,
            cache,
            actions: None,
            registry_rows: Vec::new(),
            seen_session: None,
            cached_common_directory: None,
            remote_task: None,
            remote_ticket: 0,
            _subscriptions: subscriptions,
        };
        this.texts = this.compute(cx);
        this
    }

    // ------------------------------------------------------------------ the selectors

    fn create_selectors(
        workspace: &Entity<WorkspaceController>,
        commands: &Entity<CommandRegistry>,
        settings: &Entity<SettingsStore>,
        cache: &Arc<HeaderCache>,
        cx: &mut Context<Self>,
    ) -> TitleSelectors {
        let title = cx.weak_entity();
        let repositories = {
            let (read_title, accept_workspace, before_title) = (title.clone(), workspace.clone(), title.clone());
            let siblings_workspace = workspace.downgrade();
            cx.new(|_| {
                SelectorViewModel::new(
                    "Repositories",
                    "Find a repository",
                    "Add an existing checkout or clone a repository.",
                    &[repository_commands::ADD_EXISTING, repository_commands::CLONE, repository_commands::INITIALIZE],
                    SelectorSource {
                        prepare_stamp: None,
                        prepare_read: Some(Rc::new(move |cx: &App| {
                            // Runs on a worker: it works on the snapshot taken on the UI thread when the flyout
                            // opened.
                            let rows = read_title
                                .upgrade()
                                .map(|title| title.read(cx).registry_rows.clone())
                                .unwrap_or_default();
                            // What the siblings need from the open submodule, taken here: the job runs on a worker.
                            let siblings = siblings_workspace
                                .upgrade()
                                .and_then(|workspace| workspace.read(cx).session().cloned())
                                .and_then(|session| {
                                    let superproject = session.superproject.clone()?;
                                    Some((session.git.clone(), superproject, session.location.common_directory.clone()))
                                });
                            let job: Job<Vec<Arc<RepositoryItem>>> = Box::new(move |cancel| {
                                let mut checked = Vec::with_capacity(rows.len());
                                for row in rows {
                                    cancel.check()?;
                                    if row.is_submodule {
                                        checked.push(row);
                                        continue;
                                    }
                                    let mut item = RepositoryItem::check(row.entry.clone(), row.item.is_current);
                                    set_repository_actions(&mut item);
                                    checked.push(Arc::new(item));
                                }
                                // In a submodule: its sibling submodules too, read from the superproject's files.
                                if let Some((git, superproject, common_directory)) = &siblings
                                    && let Some(current) =
                                        checked.iter().position(|row| row.is_submodule && row.item.is_current)
                                    && let Some(siblings) =
                                        git.list_submodules_of(&superproject.worktree).filter(|s| s.len() > 1)
                                {
                                    checked.remove(current);
                                    let rows = siblings.iter().map(|entry| {
                                        let is_current = entry.path == superproject.path;
                                        let state = if !entry.is_initialized() {
                                            Some("not initialized")
                                        } else if entry
                                            .head
                                            .as_deref()
                                            .is_some_and(|head| !head.eq_ignore_ascii_case(&entry.recorded))
                                        {
                                            Some("moved")
                                        } else {
                                            None
                                        };
                                        let key = if is_current {
                                            common_directory.clone()
                                        } else {
                                            entry.git_directory.clone().unwrap_or_else(|| entry.directory.clone())
                                        };
                                        Arc::new(RepositoryItem::submodule(
                                            &entry.path,
                                            &crate::workflow::display(&entry.directory),
                                            &crate::workflow::display(&key),
                                            state,
                                            entry.is_initialized(),
                                            is_current,
                                        ))
                                    });
                                    for (offset, row) in rows.enumerate() {
                                        checked.insert(current + offset, row);
                                    }
                                }
                                Ok(checked)
                            });
                            Ok(job)
                        })),
                        accept: Rc::new(move |item: Arc<RepositoryItem>, cx: &mut App| {
                            // Latest request wins: open cancels any open still running.
                            if !item.item.is_current && !item.is_missing && item.item.is_enabled {
                                accept_workspace
                                    .update(cx, |workspace, cx| workspace.open(Path::new(&item.open_path), cx));
                            }
                        }),
                        // Rows from the registry show at once; the read then checks which folders still exist
                        // (off the UI thread).
                        before_open: Some(Rc::new(move |cx: &mut App| {
                            if let Some(title) = before_title.upgrade() {
                                title.update(cx, |title, cx| title.load_repositories(cx));
                            }
                        })),
                    },
                )
            })
        };
        let worktrees = {
            let (stamp_workspace, read_workspace, accept_workspace) =
                (workspace.downgrade(), workspace.downgrade(), workspace.clone());
            let read_cache = cache.clone();
            cx.new(|_| {
                SelectorViewModel::new(
                    "Worktrees",
                    "Find a worktree",
                    "No worktrees",
                    &[repository_commands::NEW_WORKTREE],
                    SelectorSource {
                        prepare_stamp: Some(Rc::new(move |cx: &App| {
                            let session = open_session(&stamp_workspace, cx)?;
                            let (git, location, checkout) =
                                (session.git.clone(), session.location.clone(), session.checkout_path());
                            // (a making that stops changes no file the repository's stamp has: it is looked for
                            // each time the list opens)
                            let job: Job<String> = Box::new(move |_| {
                                let half_made = unfinished_worktrees(&git, &location);
                                let repository = git.read_repository_stamp(&location);
                                Ok(format!("{}\n{half_made:?}", row_stamp(&checkout, &repository)))
                            });
                            Ok(job)
                        })),
                        prepare_read: Some(Rc::new(move |cx: &App| {
                            let session = open_session(&read_workspace, cx)?;
                            let (git, location, checkout) =
                                (session.git.clone(), session.location.clone(), session.checkout_path());
                            let cache = read_cache.clone();
                            let job: Job<Vec<Arc<WorktreeItem>>> = Box::new(move |_| {
                                let trees = cache.read_inventory(&git, &location)?.worktrees;
                                // (a list of them is worth showing also where these cannot be looked for)
                                let mut half_made = unfinished_worktrees(&git, &location);
                                let mut rows: Vec<Arc<WorktreeItem>> = trees
                                    .iter()
                                    .map(|tree| {
                                        let listed = half_made.iter().position(|half| {
                                            let unfinished = half.kind == sgd_core::HalfMadeKind::Worktree;
                                            half.folder.as_deref().filter(|_| unfinished).is_some_and(|folder| {
                                                let folder = crate::workflow::display(folder);
                                                let tree = crate::workflow::display(&tree.path);
                                                PathKeys::same(Some(&folder), Some(&tree))
                                            })
                                        });
                                        if let Some(at) = listed {
                                            // (an Unlock would leave it half-made and no longer found)
                                            let half = half_made.remove(at);
                                            let item =
                                                WorktreeItem::unfinished(half, Some(tree), &location.common_directory);
                                            return Arc::new(item);
                                        }
                                        let current = PathKeys::same(
                                            Some(&crate::workflow::display(&tree.path)),
                                            Some(&checkout),
                                        );
                                        let mut item = WorktreeItem::new(tree.clone(), current);
                                        // R32 rules (MainWindow.Worktrees.cs:12-27), per row: lock and move an
                                        // unlocked linked worktree, unlock a locked one, delete a linked, unlocked,
                                        // present one. The main checkout and a bare repository have no actions, a
                                        // missing worktree only "Move…" (or "Delete…", which finishes its removal).
                                        let mut actions: Vec<&str> = Vec::with_capacity(3);
                                        if WorktreeRules::can_unlock(tree) {
                                            actions.push(repository_commands::UNLOCK_WORKTREE);
                                        }
                                        if WorktreeRules::can_lock(tree) {
                                            actions.push(repository_commands::LOCK_WORKTREE);
                                        }
                                        if WorktreeRules::can_move(tree) {
                                            actions.push(repository_commands::MOVE_WORKTREE);
                                        }
                                        if WorktreeRules::can_delete(tree) {
                                            actions.push(repository_commands::DELETE_WORKTREE);
                                        }
                                        item.item.set_actions(actions);
                                        Arc::new(item)
                                    })
                                    .collect();
                                // those that the list of the worktrees does not have
                                rows.extend(half_made.into_iter().map(|half| {
                                    let common = &location.common_directory;
                                    let item = match half.kind {
                                        sgd_core::HalfMadeKind::Unproven => WorktreeItem::left_behind(half, common),
                                        _ => WorktreeItem::unfinished(half, None, common),
                                    };
                                    Arc::new(item)
                                }));
                                Ok(rows)
                            });
                            Ok(job)
                        })),
                        accept: Rc::new(move |item: Arc<WorktreeItem>, cx: &mut App| {
                            if !item.item.is_current && item.item.is_enabled {
                                accept_workspace.update(cx, |workspace, cx| workspace.open(&item.tree.path, cx));
                            }
                        }),
                        before_open: None,
                    },
                )
            })
        };
        let branches = {
            let (stamp_workspace, read_workspace, accept_title) =
                (workspace.downgrade(), workspace.downgrade(), title.clone());
            let (read_cache, accept_commands) = (cache.clone(), commands.clone());
            let accept_workspace = workspace.clone();
            cx.new(|_| {
                SelectorViewModel::new(
                    "Branches",
                    "Find a branch",
                    "No local branches",
                    &[repository_commands::NEW_BRANCH],
                    SelectorSource {
                        prepare_stamp: Some(Rc::new(move |cx: &App| {
                            let session = open_session(&stamp_workspace, cx)?;
                            let (git, location, checkout) =
                                (session.git.clone(), session.location.clone(), session.checkout_path());
                            let job: Job<String> =
                                Box::new(move |_| Ok(row_stamp(&checkout, &git.read_repository_stamp(&location))));
                            Ok(job)
                        })),
                        prepare_read: Some(Rc::new(move |cx: &App| {
                            let session = open_session(&read_workspace, cx)?;
                            let cache = read_cache.clone();
                            let (git, location) = (session.git.clone(), session.location.clone());
                            let (head_names, checkout) = (session.status.branch.clone(), session.checkout_path());
                            let is_busy = read_workspace
                                .upgrade()
                                .is_some_and(|workspace| workspace.read(cx).takes_busy_list_read());
                            let job: Job<Vec<Arc<BranchItem>>> = Box::new(move |cancel| {
                                if is_busy {
                                    let reason = "the file of a branch is in use".into();
                                    let busy = sgd_core::Busy { operation: "branches".into(), reason };
                                    return Err(anyhow::Error::new(busy));
                                }
                                let (inventory, details) = cache.read_branches(&git, &location, cancel)?;
                                // Which entry HEAD leads to is the core's answer: no names are compared here.
                                let current = inventory.current;
                                let branches = inventory.branches;
                                let mut list: Vec<BranchItem> = branches
                                    .iter()
                                    .map(|branch| {
                                        let is_current = Some(&branch.name) == current.as_ref();
                                        let mut item = BranchItem::new(
                                            branch.clone(),
                                            is_current,
                                            Some(&checkout),
                                            details.tracking.get(&branch.name).cloned(),
                                        );
                                        item.head_spells_it_otherwise = is_current && head_names != current;
                                        if !is_current {
                                            // Merge needs a current branch; delete only a branch no worktree has
                                            // checked out (R32).
                                            let mut actions: Vec<&str> = Vec::with_capacity(3);
                                            actions.push(repository_commands::COMPARE_BRANCHES);
                                            if head_names.is_some() {
                                                actions.push(repository_commands::MERGE_BRANCH);
                                            }
                                            if branch.worktree_path.is_none() {
                                                actions.push(repository_commands::DELETE_BRANCH);
                                            }
                                            item.item.set_actions(actions);
                                        }
                                        item
                                    })
                                    .collect();
                                // An unborn current branch is not listed by for-each-ref: show it first (R32
                                // behaviour).
                                if let Some(current) = &head_names
                                    && !list.iter().any(|item| item.item.is_current)
                                {
                                    list.insert(
                                        0,
                                        BranchItem::new(
                                            BranchReference {
                                                name: current.clone(),
                                                worktree_path: Some(checkout.clone().into()),
                                            },
                                            true,
                                            Some(&checkout),
                                            None,
                                        ),
                                    );
                                }
                                Ok(list.into_iter().map(Arc::new).collect())
                            });
                            Ok(job)
                        })),
                        accept: Rc::new(move |item: Arc<BranchItem>, cx: &mut App| {
                            let Some(session) = accept_workspace.read(cx).session().cloned() else { return };
                            if !item.can_be_switched_to() {
                                return;
                            }
                            let actions = accept_title.upgrade().and_then(|title| title.read(cx).actions.clone());
                            if item.is_checked_out_elsewhere(Some(&session.checkout_path())) {
                                // Routing (R32): a branch checked out in another worktree opens that worktree.
                                let path = item.worktree_path().unwrap_or_default();
                                match actions {
                                    Some(actions) => actions.update(cx, |actions, cx| {
                                        actions.open_branch_worktree(item.branch.name.clone(), path, cx)
                                    }),
                                    None => accept_workspace
                                        .update(cx, |workspace, cx| workspace.open(Path::new(&path), cx)),
                                }
                                return;
                            }
                            let ran = actions.is_some_and(|actions| {
                                actions.update(cx, |actions, cx| {
                                    actions.run_row_action(
                                        repository_commands::SWITCH_BRANCH,
                                        RowTarget::Branch(item.clone()),
                                        cx,
                                    )
                                })
                            });
                            if !ran {
                                let (implemented, tooltip) = accept_commands
                                    .read(cx)
                                    .get(repository_commands::SWITCH_BRANCH)
                                    .map(|command| (command.is_implemented(), command.tooltip().clone()))
                                    .unwrap_or_default();
                                let notice = if implemented {
                                    tooltip
                                } else {
                                    "Switching branches is not available yet".into()
                                };
                                if let Some(operations) =
                                    accept_title.upgrade().map(|title| title.read(cx).operations.clone())
                                {
                                    operations
                                        .update(cx, |tracker, cx| tracker.show_notice(Some(notice), Vec::new(), cx));
                                }
                            }
                        }),
                        before_open: None,
                    },
                )
            })
        };
        let _ = settings;
        TitleSelectors { repositories, worktrees, branches }
    }

    /// Connects the command handlers that need dialogs and the platform (called once by the shell). C#:
    /// `AttachActions`.
    pub fn attach_actions(
        &mut self,
        dialogs: Entity<DialogService>,
        files: Rc<dyn FilePicker>,
        hooks: Rc<dyn HeaderHooks>,
        os: OsFamily,
        cx: &mut Context<Self>,
    ) -> Entity<HeaderActions> {
        if let Some(actions) = &self.actions {
            return actions.clone();
        }
        let deps = HeaderDeps {
            workspace: self.workspace.clone(),
            commands: self.commands.clone(),
            dialogs,
            operations: self.operations.clone(),
            settings: self.settings.clone(),
            title: cx.weak_entity(),
            selectors: self.selectors.clone(),
            cache: self.cache.clone(),
            sync: self.sync.cell(),
            files,
            hooks,
            os,
        };
        let actions = cx.new(|cx| HeaderActions::new(deps, cx));
        actions.update(cx, |actions, cx| actions.attach(cx));
        self.actions = Some(actions.clone());
        actions
    }

    /// The header's command handlers (set by `attach_actions`).
    pub fn actions(&self) -> Option<&Entity<HeaderActions>> {
        self.actions.as_ref()
    }

    pub fn selectors(&self) -> &TitleSelectors {
        &self.selectors
    }

    pub fn repository_selector(&self) -> &Entity<SelectorViewModel<RepositoryItem>> {
        &self.selectors.repositories
    }

    pub fn worktree_selector(&self) -> &Entity<SelectorViewModel<WorktreeItem>> {
        &self.selectors.worktrees
    }

    pub fn branch_selector(&self) -> &Entity<SelectorViewModel<BranchItem>> {
        &self.selectors.branches
    }

    /// The sync button's state.
    pub fn sync(&self) -> &SyncViewModel {
        &self.sync
    }

    /// The commits card of the sync button (follows `sync` and every status refresh).
    pub fn sync_card(&self) -> &Entity<SyncCardViewModel> {
        &self.sync_card
    }

    /// The caches the dialogs open with (and the selectors read through).
    pub fn cache(&self) -> &Arc<HeaderCache> {
        &self.cache
    }

    /// Switching checkout is disabled while a write runs (inconsistency 9).
    pub fn can_switch(&self, cx: &App) -> bool {
        !self.operations.read(cx).is_writing()
    }

    /// The branch chip: also disabled while a merge, rebase or other operation is in progress (R32).
    pub fn can_switch_branch(&self, cx: &App) -> bool {
        // (also while large files come and a branch can be made: "New branch…" is in the list that opens here)
        self.operations.read(cx).holds_off(Beside::NewBranch).is_none()
            && self.workspace.read(cx).session().is_some_and(|session| session.status.operation.is_none())
    }

    /// The repository's remotes, or `None` while they are being read.
    pub fn remotes(&self, cx: &App) -> Option<Arc<Vec<String>>> {
        let session = self.workspace.read(cx).session()?.clone();
        self.cache.remotes(&session.location.common_directory.to_string_lossy())
    }

    /// Re-reads the remotes (after a remote was added or removed).
    pub fn refresh_remotes(&mut self, cx: &mut Context<Self>) {
        let session = self.workspace.read(cx).session().cloned();
        self.read_remotes(session, true, cx);
    }

    /// A write changed refs or worktrees: cached rows are re-read (now if a flyout is open).
    pub fn invalidate_lists(&self, cx: &mut App) {
        self.selectors.invalidate_lists(cx);
    }

    /// Closes whichever selector flyout is open.
    pub fn close_flyouts(&self, cx: &mut App) {
        self.selectors.close_flyouts(cx);
    }

    pub(crate) fn repository_removed(&mut self, common_directory: &str, cx: &mut Context<Self>) {
        cx.emit(TitleBarEvent::RepositoryRemoved(common_directory.to_string()));
    }

    // ------------------------------------------------------------------ the repository registry's rows

    /// The repository flyout opened: rows come from the registry at once (no disk or Git access).
    pub fn load_repositories(&mut self, cx: &mut Context<Self>) {
        let rows = self.registry_rows(cx);
        self.registry_rows = rows.clone();
        self.selectors.repositories.update(cx, |selector, cx| selector.set_items(rows, None, cx));
    }

    fn registry_rows(&self, cx: &App) -> Vec<Arc<RepositoryItem>> {
        let session = self.workspace.read(cx).session().cloned();
        let superproject = session.as_ref().and_then(|session| session.superproject.clone());
        let mut entries: Vec<RecentRepository> = self.settings.read(cx).current().recent.clone();
        let hosts = |entry: &RecentRepository, worktree: &str| {
            PathKeys::same(Some(&entry.main_path), Some(worktree))
                || PathKeys::same(Some(&entry.checkout_path), Some(worktree))
        };
        if let Some(session) = &session {
            let common = session.location.common_directory.to_string_lossy().into_owned();
            // An open submodule is listed under its superproject (nested), not as a repository of its own.
            if superproject.is_none()
                && !entries.iter().any(|entry| PathKeys::same(Some(&entry.common_directory), Some(&common)))
            {
                entries
                    .insert(0, RecentRepository::new(common, session.main_path.clone(), session.checkout_path(), None));
            }
        }
        if let Some(superproject) = &superproject {
            let worktree = crate::workflow::display(&superproject.worktree);
            if !entries.iter().any(|entry| hosts(entry, &worktree)) {
                let common = Path::new(&worktree).join(".git").to_string_lossy().into_owned();
                entries.insert(0, RecentRepository::new(common, worktree.clone(), worktree, None));
            }
        }
        let mut rows: Vec<Arc<RepositoryItem>> = entries
            .into_iter()
            .map(|entry| {
                let current = superproject.is_none()
                    && session.as_ref().is_some_and(|session| {
                        PathKeys::same(
                            Some(&entry.common_directory),
                            Some(&session.location.common_directory.to_string_lossy()),
                        )
                    });
                let mut item = RepositoryItem::new(entry, current, None, false, None);
                set_repository_actions(&mut item);
                Arc::new(item)
            })
            .collect();
        let Some(session) = session else { return rows };
        // The open repository's submodules (or, in a submodule, the open one) under the row of the repository that
        // holds them.
        let host = match &superproject {
            Some(superproject) => {
                let worktree = crate::workflow::display(&superproject.worktree);
                rows.iter().position(|row| hosts(&row.entry, &worktree))
            }
            None => rows.iter().position(|row| row.item.is_current),
        };
        let Some(host) = host else { return rows };
        let nested: Vec<Arc<RepositoryItem>> = match &superproject {
            Some(superproject) => vec![Arc::new(RepositoryItem::submodule(
                &superproject.path,
                &session.checkout_path(),
                &session.location.common_directory.to_string_lossy(),
                None,
                true,
                true,
            ))],
            None => {
                let list = self.workspace.read(cx).submodule_list().read(cx);
                let mut items: Vec<_> = list.items().to_vec();
                items.sort_by(|a, b| a.path().cmp(b.path()));
                items
                    .iter()
                    .map(|item| {
                        let entry: &SubmoduleEntry = &item.entry;
                        let directory = crate::workflow::display(&entry.directory);
                        let key = entry
                            .git_directory
                            .as_deref()
                            .map(crate::workflow::display)
                            .unwrap_or_else(|| directory.clone());
                        Arc::new(RepositoryItem::submodule(
                            item.path(),
                            &directory,
                            &key,
                            (!item.is_checking).then_some(item.state_text.as_str()),
                            item.is_initialized(),
                            false,
                        ))
                    })
                    .collect()
            }
        };
        rows.splice(host + 1..host + 1, nested);
        rows
    }

    // ------------------------------------------------------------------ the chips

    pub fn repository_text(&self) -> &SharedString {
        &self.texts.repository
    }

    pub fn repository_tooltip(&self) -> &SharedString {
        &self.texts.repository_tooltip
    }

    /// For an open submodule, its superproject before its name in the chip ("platform ›", muted); else empty.
    pub fn repository_parent_text(&self) -> &SharedString {
        &self.texts.repository_parent
    }

    pub fn has_repository_parent(&self) -> bool {
        !self.texts.repository_parent.is_empty()
    }

    pub fn worktree_text(&self) -> &SharedString {
        &self.texts.worktree
    }

    pub fn worktree_tooltip(&self) -> &SharedString {
        &self.texts.worktree_tooltip
    }

    pub fn branch_text(&self) -> &SharedString {
        &self.texts.branch
    }

    pub fn branch_tooltip(&self) -> &SharedString {
        &self.texts.branch_tooltip
    }

    /// The branch chip is shown for a checkout with a working tree (not for a bare repository).
    pub fn show_branch(&self) -> bool {
        self.texts.show_branch
    }

    /// The repository's worktrees (the worktree selector's rows).
    pub fn worktrees(&self) -> &Arc<Vec<Worktree>> {
        &self.worktrees
    }

    /// The repository's local branches (the branch selector's rows).
    pub fn branches(&self) -> &Arc<Vec<BranchReference>> {
        &self.branches
    }

    /// The rows are being read.
    pub fn is_reading(&self) -> bool {
        self.reading
    }

    fn update(&mut self, cx: &mut Context<Self>) {
        let texts = self.compute(cx);
        if texts != self.texts {
            self.texts = texts;
            cx.notify();
        }
        let session = self.workspace.read(cx).session().cloned();
        let changed = match (&session, &self.seen_session) {
            (Some(new), Some(old)) => !Rc::ptr_eq(new, old),
            (None, None) => false,
            _ => true,
        };
        if changed {
            self.seen_session = session.clone();
            self.session_changed(session, cx);
        }
    }

    /// C#: `Update` (the session property changed): the sync button follows the new status.
    fn session_changed(&mut self, session: Option<Rc<WorkspaceSession>>, cx: &mut Context<Self>) {
        let Some(session) = session else {
            self.remote_ticket += 1;
            self.remote_task = None;
            self.apply_sync(None, None, cx);
            self.cached_common_directory = None;
            self.selectors.worktrees.update(cx, |selector, cx| selector.invalidate(cx));
            self.selectors.branches.update(cx, |selector, cx| selector.invalidate(cx));
            return;
        };
        let common = session.location.common_directory.to_string_lossy().into_owned();
        let same_repository =
            self.cached_common_directory.as_deref().is_some_and(|cached| PathKeys::same(Some(cached), Some(&common)));
        if self.cached_common_directory.is_some() && !same_repository {
            self.selectors.worktrees.update(cx, |selector, cx| selector.invalidate(cx));
            self.selectors.branches.update(cx, |selector, cx| selector.invalidate(cx));
        }
        self.cached_common_directory = Some(common.clone());
        // Remotes: the cached list of this repository is used at once (no provisional verb when switching
        // worktrees); a new repository shows the neutral pending state until its remotes are read.
        let remotes = self.cache.remotes(&common);
        self.apply_sync(Some(session.clone()), remotes.as_ref().map(|remotes| remotes.as_slice()), cx);
        self.read_remotes(Some(session), false, cx);
    }

    fn apply_sync(
        &mut self,
        session: Option<Rc<WorkspaceSession>>,
        remotes: Option<&[String]>,
        cx: &mut Context<Self>,
    ) {
        let state: SyncState = SyncViewModel::compute(session.as_deref(), remotes);
        let commands = self.commands.clone();
        self.sync.apply(state.clone(), &commands, cx);
        self.sync_card.update(cx, |card, cx| card.update(session, state, cx));
        cx.notify();
    }

    /// Reads the remotes off the UI thread from the repository's inventory (Core's inventory): while its stamp shows
    /// no change to references, configuration or worktrees, nothing is read again (every refresh changes the
    /// session). `force` re-reads (after remotes were edited).
    fn read_remotes(&mut self, session: Option<Rc<WorkspaceSession>>, force: bool, cx: &mut Context<Self>) {
        let Some(session) = session else { return };
        self.remote_ticket += 1;
        let ticket = self.remote_ticket;
        if force {
            self.cache.forget_inventory();
        }
        let (git, location, cache) = (session.git.clone(), session.location.clone(), self.cache.clone());
        let is_busy = self.workspace.read(cx).takes_busy_remote_read();
        let read = cx.background_spawn(crate::threading::guarded_read(async move {
            if is_busy {
                let reason = "the file of a branch is in use".into();
                return Err(anyhow::Error::new(sgd_core::Busy { operation: "remotes".into(), reason }));
            }
            cache.read_inventory(&git, &location).map(|inventory| inventory.remotes)
        }));
        self.remote_task = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if ticket != this.remote_ticket {
                    return;
                }
                let Some(current) = this.workspace.read(cx).session().cloned() else { return };
                let common = session.location.common_directory.to_string_lossy().into_owned();
                if !PathKeys::same(Some(&current.location.common_directory.to_string_lossy()), Some(&common)) {
                    return;
                }
                // A busy repository does not say "no remotes": the button stays pending until a reading succeeds.
                let busy = result.as_ref().is_err_and(|error| sgd_core::busy(error).is_some());
                this.workspace.update(cx, |workspace, cx| workspace.remotes_read(busy, cx));
                match result {
                    Ok(names) => {
                        this.cache.set_remotes(&common, names.clone());
                        this.apply_sync(Some(current), Some(names.as_slice()), cx);
                    }
                    // Unknown remotes must not leave the button pending forever: treat as none (Add remote… then
                    // explains).
                    Err(error) => {
                        if let Some(internal) = error.downcast_ref::<crate::threading::InternalError>() {
                            // A read that panicked does not say "no remotes": the button stays pending and the error shows.
                            this.operations.update(cx, |tracker, cx| {
                                tracker.report_error(internal.operation_error(Some("Reading the remotes")), cx)
                            });
                        } else if !busy && this.cache.remotes(&common).is_none() {
                            log::warn!("reading the remotes failed: {error:#}");
                            this.cache.set_remotes(&common, Arc::default());
                            this.apply_sync(Some(current), Some(&[]), cx);
                        }
                    }
                }
            })
            .ok();
        }));
    }

    fn compute(&self, cx: &gpui::App) -> Texts {
        let commands = self.commands.read(cx);
        let gesture =
            |id: &str| commands.get(id).and_then(|command| command.gesture_text().cloned()).unwrap_or_default();
        let Some(session) = self.workspace.read(cx).session() else {
            return Texts {
                repository: "Open a repository".into(),
                repository_tooltip: format!(
                    "Choose a repository ({})",
                    gesture(repository_commands::SHOW_REPOSITORIES)
                )
                .into(),
                ..Texts::default()
            };
        };
        let state = if session.location.is_bare {
            "bare repository"
        } else if PathKeys::same(Some(&session.checkout_path()), Some(&session.main_path)) {
            "main worktree"
        } else {
            "linked worktree"
        };
        let branches = gesture(repository_commands::SHOW_BRANCHES);
        let branch_tooltip = match (&session.status.operation, &session.status.upstream) {
            (Some(operation), _) => {
                format!("{}.\n{}", operation_line(operation, session.status.may_have_conflicts()), session.branch_name)
            }
            (None, Some(upstream)) => {
                format!("Choose or manage a branch ({branches})\n{} → {upstream}", session.branch_name)
            }
            (None, None) => format!("Choose or manage a branch ({branches})\n{}", session.branch_name),
        };
        Texts {
            repository: session.repository_name.clone().into(),
            repository_parent: session
                .superproject
                .as_ref()
                .map(|parent| SharedString::from(format!("{} ›", parent.name())))
                .unwrap_or_default(),
            repository_tooltip: match &session.superproject {
                Some(superproject) => format!(
                    "{}, a submodule of {}\n{}",
                    session.repository_name,
                    superproject.name(),
                    session.main_path
                ),
                None => format!("{}\n{}", session.repository_name, session.main_path),
            }
            .into(),
            worktree: session.worktree_name.clone().into(),
            worktree_tooltip: format!(
                "Choose or manage a worktree ({})\n{}\n{state}",
                gesture(repository_commands::SHOW_WORKTREES),
                session.checkout_path()
            )
            .into(),
            branch: session.branch_name.clone().into(),
            branch_tooltip: branch_tooltip.into(),
            show_branch: !session.location.is_bare,
        }
    }

    fn clear_lists(&mut self, cx: &mut Context<Self>) {
        if !self.worktrees.is_empty() || !self.branches.is_empty() {
            self.worktrees = Arc::default();
            self.branches = Arc::default();
            cx.notify();
        }
    }

    /// Reads the worktrees and the branches of `session` in the background (latest wins).
    fn read_lists(&mut self, session: Rc<WorkspaceSession>, cx: &mut Context<Self>) {
        let (git, location) = (session.git.clone(), session.location.clone());
        let worktrees = cx.background_spawn({
            let (git, location) = (git.clone(), location.clone());
            crate::threading::guarded_read(async move { git.worktrees(&location) })
        });
        let workspace = self.workspace.clone();
        let is_busy = workspace.read(cx).takes_busy_list_read();
        let branches = cx.background_spawn(crate::threading::guarded_read(async move {
            if is_busy {
                let reason = "the file of a branch is in use".into();
                return Err(anyhow::Error::new(sgd_core::Busy { operation: "branches".into(), reason }));
            }
            git.branches(&location)
        }));
        self.reading = true;
        self.read_task = Some(cx.spawn(async move |this, cx| {
            let worktrees = worktrees.await;
            let mut busy = worktrees.as_ref().is_err_and(|error| sgd_core::busy(error).is_some());
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| match worktrees {
                Ok(list) if *this.worktrees != list => {
                    this.worktrees = Arc::new(list);
                    cx.notify();
                }
                Ok(_) => {}
                Err(error) => log::warn!("reading the worktrees failed: {error:#}"),
            })
            .ok();
            let branches = branches.await;
            busy |= branches.as_ref().is_err_and(|error| sgd_core::busy(error).is_some());
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                this.reading = false;
                match branches {
                    Ok(list) if *this.branches != list => {
                        this.branches = Arc::new(list);
                        cx.notify();
                    }
                    Ok(_) => {}
                    Err(error) => log::warn!("reading the branches failed: {error:#}"),
                }
            })
            .ok();
            workspace.update(cx, |workspace, cx| workspace.lists_read(busy, cx));
            if !busy {
                this.update(cx, |this, cx| {
                    this.selectors.worktrees.update(cx, |selector, cx| selector.read_again_if_busy(cx));
                    this.selectors.branches.update(cx, |selector, cx| selector.read_again_if_busy(cx));
                })
                .ok();
            }
        }));
    }
}

/// The open session, or the error C# throws when a flyout reads without a repository.
fn open_session(workspace: &gpui::WeakEntity<WorkspaceController>, cx: &App) -> anyhow::Result<Rc<WorkspaceSession>> {
    workspace
        .upgrade()
        .and_then(|workspace| workspace.read(cx).session().cloned())
        .ok_or_else(|| anyhow!("No repository is open."))
}

/// The flyout rows' stamp: Core's `RepositoryStamp` components that can change worktree and branch rows (HEAD,
/// references, configuration, worktree metadata), and the checkout (rows mark the current one). C#: `RowStamp`.
pub fn row_stamp(checkout: &str, stamp: &RepositoryStamp) -> String {
    format!("{checkout}|{:x}|{:x}|{:x}|{:x}", stamp.head, stamp.references, stamp.configuration, stamp.worktrees)
}

/// A missing repository can only be removed; the others also open their settings.
fn set_repository_actions(item: &mut RepositoryItem) {
    if item.is_missing {
        item.item.set_actions([repository_commands::REMOVE_REPOSITORY]);
    } else {
        item.item.set_actions([repository_commands::REPOSITORY_SETTINGS, repository_commands::REMOVE_REPOSITORY]);
    }
}
