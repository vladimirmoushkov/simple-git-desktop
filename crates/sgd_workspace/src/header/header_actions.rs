//! Port of `Header/HeaderActions.cs`: the title bar's actions: the repository registry (add, clone, initialize,
//! remove), worktrees (new, move, lock, unlock, delete), branches (switch, new, merge, delete) and sync (fetch, pull,
//! push, publish, rewrite). Each is a registry command; every write goes through the operation tracker, checks after
//! its dialog that the same checkout is still open and nothing else is writing, and then re-reads the checkout and the
//! cached flyout rows. The partial classes of C# are the sibling modules `header_actions_*`.
//!
//! Enable rules follow R32 (PARITY §2-4) and are also gated on "ready" (open, not opening, not writing): R32 left
//! Move, Lock, Unlock and Remove registration enabled during writes and then dropped them silently (inconsistency 9).
//!
//! Deviations from C#:
//! - Command handlers take no row parameter (see `commands::app_command`), so a registry command acts as C# does
//!   without a row: on the open worktree (worktree commands), or not at all (branch commands need a row). The rows of
//!   the flyouts call the entity's methods with their item (`HeaderActions::run_row_action`); `HeaderGates::can_run`
//!   takes the row for the flyouts' enable state.
//! - The enable rules live in `HeaderGates`, which reads only the workspace, the operation tracker and the sync cell:
//!   a `when` closure runs while the command registry is leased, so it must not read `HeaderActions` or the title bar.
//! - A dialog is created and shown in the same update as the command (never behind an `await`); what C# resolves with
//!   `await` before the dialog (the cached rows) is read synchronously here, and only a missing cache goes through
//!   `read_async`.
//! - Saved authentication that Core cannot run (a mode this version does not know) stops the transport with the error
//!   before it starts; C# fails when Core builds the SSH command.
//! - The speed-up, forgetting a repository's identity, the clone dialog's authentication fields and "Add remote…" are
//!   the settings feature's: they go through `HeaderHooks`.
//!
//! UI thread.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::anyhow;
use gpui::{App, AppContext as _, AsyncApp, Context, Entity, SharedString, Task, WeakEntity};
use sgd_core::{Cancel, Git, HalfMadeKind, Progress, RepositoryLocation, WriteKind};

use super::close_guard::CloseGuard;
use super::header_actions_large_files::LargeFilesLook;
use super::header_cache::HeaderCache;
use super::hooks::HeaderHooks;
use super::repository_registry::WorktreeRules;
use crate::commands::{CommandHandler, CommandRegistry, repository_commands as ids};
use crate::dialogs::{DialogModel, DialogService};
use crate::operations::{
    Beside, GitOperationProgress, OperationError, OperationEvent, OperationHandle, OperationOptions, OperationTracker,
};
use crate::platform::{FilePicker, OsFamily, ShellLauncher};
use crate::selectors::{BranchItem, RepositoryItem, WorktreeItem};
use crate::settings::{PathKeys, SettingsStore};
use crate::shell::{SyncCell, TitleBarViewModel, TitleSelectors};
use crate::signin::{SignInEngines, SignInFlow, adapter, run_asking, signing_question};
use crate::threading::Clock;
use crate::workflow::CompareSide;
use crate::workflow::{WorkspaceController, WorkspaceEvent, WorkspaceSession};

pub const BLOCKED_BY_WRITE: &str = "Wait for the running Git operation to finish.";
pub const CHECKOUT_CHANGED: &str = "The checkout changed meanwhile. Try again.";

/// The row a flyout action runs on (C#: the command's parameter).
#[derive(Clone)]
pub enum RowTarget {
    Repository(Arc<RepositoryItem>),
    Worktree(Arc<WorktreeItem>),
    Branch(Arc<BranchItem>),
}

/// What happens once a checkout a registry action asked for has opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SpeedUpAfterOpen {
    None,
    Silent,
    Chosen,
}

/// `known`: the common directories in the list when the open was asked for (a speed-up applies only to a new one).
pub(super) struct PendingOpen {
    pub(super) path: String,
    pub(super) notice: Option<String>,
    pub(super) speed_up: SpeedUpAfterOpen,
    pub(super) known: HashSet<String>,
}

/// What runs once a write succeeded, instead of the re-read of the checkout.
pub(super) type AfterWrite = Box<dyn FnOnce(&mut HeaderActions, &mut Context<HeaderActions>)>;

/// What runs when what a dialog reads behind it fails.
pub(super) type FailedBehind<D> = Box<dyn FnOnce(&mut D, anyhow::Error, &mut Context<D>)>;

/// What `HeaderActions` is built from.
pub struct HeaderDeps {
    pub workspace: Entity<WorkspaceController>,
    pub commands: Entity<CommandRegistry>,
    pub dialogs: Entity<DialogService>,
    pub operations: Entity<OperationTracker>,
    pub settings: Entity<SettingsStore>,
    pub title: WeakEntity<TitleBarViewModel>,
    pub selectors: TitleSelectors,
    pub cache: Arc<HeaderCache>,
    pub sync: SyncCell,
    pub files: Rc<dyn FilePicker>,
    pub hooks: Rc<dyn HeaderHooks>,
    pub os: OsFamily,
}

/// C#: `HeaderActions`.
pub struct HeaderActions {
    pub(super) workspace: Entity<WorkspaceController>,
    pub(super) commands: Entity<CommandRegistry>,
    pub(super) dialogs: Entity<DialogService>,
    pub(super) operations: Entity<OperationTracker>,
    pub(super) settings: Entity<SettingsStore>,
    pub(super) title: WeakEntity<TitleBarViewModel>,
    pub(super) selectors: TitleSelectors,
    pub(super) cache: Arc<HeaderCache>,
    pub(super) gates: HeaderGates,
    pub(super) files: Rc<dyn FilePicker>,
    pub(super) hooks: Rc<dyn HeaderHooks>,
    pub(super) os: OsFamily,
    pub(super) close_guard: Entity<CloseGuard>,
    pub(super) pending_open: Option<PendingOpen>,
    /// The network engine's sign-in side for a `Git` (the built-in engine; tests and renders hand out a fake).
    pub(super) sign_in_engine: SignInEngines,
    _subscriptions: [gpui::Subscription; 3],
    /// The look for files that hold only their Git LFS pointer, and the checkout it was for.
    pub(super) large_files_look: gpui::Task<()>,
    /// Cancels the work of that look; dropping the task alone does not.
    pub(super) large_files_cancel: sgd_core::Cancel,
    pub(super) large_files_of: Option<String>,
    pub(super) large_files_engine: LargeFilesLook,
}

/// The enable rules of the header's commands. It reads the workspace, the operation tracker and the sync state only, so
/// a command's `when` closure can use it while the registry is leased.
#[derive(Clone)]
pub struct HeaderGates {
    workspace: WeakEntity<WorkspaceController>,
    operations: WeakEntity<OperationTracker>,
    sync: SyncCell,
    /// Opens folders, once the app has handed it over ([`HeaderActions::set_launcher`]).
    launcher: Launcher,
}

type Launcher = Rc<RefCell<Option<Arc<dyn ShellLauncher>>>>;

impl HeaderGates {
    pub fn new(workspace: &Entity<WorkspaceController>, operations: &Entity<OperationTracker>, sync: SyncCell) -> Self {
        Self {
            workspace: workspace.downgrade(),
            operations: operations.downgrade(),
            sync,
            launcher: Launcher::default(),
        }
    }

    pub(super) fn launcher(&self) -> Option<Arc<dyn ShellLauncher>> {
        self.launcher.borrow().clone()
    }

    pub fn session(&self, cx: &App) -> Option<Rc<WorkspaceSession>> {
        self.workspace.upgrade().and_then(|workspace| workspace.read(cx).session().cloned())
    }

    fn has_session(&self, cx: &App) -> bool {
        self.workspace.upgrade().is_some_and(|workspace| workspace.read(cx).has_session())
    }

    fn is_opening(&self, cx: &App) -> bool {
        self.workspace.upgrade().is_some_and(|workspace| workspace.read(cx).is_opening())
    }

    pub fn is_writing(&self, cx: &App) -> bool {
        self.operations.upgrade().is_some_and(|tracker| tracker.read(cx).is_writing())
    }

    /// R32's "ready": a checkout is open, nothing is opening and no write runs.
    pub fn ready(&self, cx: &App) -> bool {
        self.has_session(cx) && !self.is_opening(cx) && !self.is_writing(cx)
    }

    /// `ready` for a write that may start while large files come for another one.
    fn ready_beside(&self, what: Beside, cx: &App) -> bool {
        self.has_session(cx)
            && !self.is_opening(cx)
            && self.operations.upgrade().is_some_and(|tracker| tracker.read(cx).holds_off(what).is_none())
    }

    pub fn not_ready_reason(&self, cx: &App) -> Option<String> {
        self.not_ready_for(None, cx)
    }

    fn not_ready_for(&self, what: Option<Beside>, cx: &App) -> Option<String> {
        if !self.has_session(cx) {
            Some("Open a repository first".into())
        } else if self.is_opening(cx) {
            Some("Wait for the checkout to open".into())
        } else if let Some(tracker) = self.operations.upgrade() {
            let tracker = tracker.read(cx);
            match what {
                Some(what) => tracker.holds_off(what),
                None => tracker.writing_reason(),
            }
            .map(str::to_string)
        } else {
            None
        }
    }

    /// R32: the branch picker is for a checkout with a working tree and no merge, rebase or other operation.
    fn can_use_branches(&self, cx: &App) -> bool {
        self.session(cx).is_some_and(|session| !session.location.is_bare && session.status.operation.is_none())
    }

    /// R32 `CanEditHistory`: ready, a working checkout on a branch with a HEAD and no operation in progress.
    fn can_edit_history(&self, cx: &App) -> bool {
        self.ready(cx)
            && self.session(cx).is_some_and(|session| {
                !session.location.is_bare
                    && session.status.operation.is_none()
                    && session.status.branch.is_some()
                    && session.status.head.is_some()
            })
    }

    /// The branch and its upstream each have commits that the other lacks.
    fn is_diverged(&self, cx: &App) -> bool {
        self.session(cx).is_some_and(|session| {
            session.status.ahead > 0 && session.status.behind > 0 && session.status.upstream.is_some()
        })
    }

    fn branches_blocked(&self, what: Option<Beside>, cx: &App) -> Option<String> {
        if let Some(reason) = self.not_ready_for(what, cx) {
            return Some(reason);
        }
        let session = self.session(cx)?;
        if session.location.is_bare {
            Some("A bare repository has no checked-out branch".into())
        } else {
            session.status.operation.as_ref().map(|operation| format!("{operation}. Finish it first"))
        }
    }

    /// Why the open repository offers no `command` (the built-in engine only reads it), or `None`.
    fn not_offered(&self, command: &str, cx: &App) -> Option<String> {
        let write = match command {
            ids::SWITCH_BRANCH => WriteKind::Switch,
            ids::NEW_BRANCH => WriteKind::CreateBranch,
            ids::MERGE_BRANCH | ids::RESOLVE_DIVERGED => WriteKind::Merge,
            ids::DELETE_BRANCH => WriteKind::DeleteBranch,
            ids::NEW_WORKTREE => WriteKind::AddWorktree,
            ids::LOCK_WORKTREE => WriteKind::LockWorktree,
            ids::UNLOCK_WORKTREE => WriteKind::UnlockWorktree,
            ids::REMOVE_LEFT_WORKTREE => WriteKind::RemoveWorktree,
            ids::MOVE_WORKTREE => WriteKind::MoveWorktree,
            ids::DELETE_WORKTREE => WriteKind::RemoveWorktree,
            ids::FETCH => WriteKind::Fetch,
            ids::PULL => WriteKind::Pull,
            ids::PUSH => WriteKind::Push,
            ids::REWRITE_REMOTE => WriteKind::RewriteRemote,
            ids::DOWNLOAD_LFS => WriteKind::DownloadLargeFiles,
            _ => return None,
        };
        self.session(cx)?.write_blocked(write)
    }

    /// Whether `command` may run now, on `row` (`None`: from a shortcut or menu without a row).
    pub fn can_run(&self, command: &str, row: Option<&RowTarget>, cx: &App) -> bool {
        let branch = match row {
            Some(RowTarget::Branch(item)) => Some(item),
            _ => None,
        };
        let worktree = match row {
            Some(RowTarget::Worktree(item)) => Some(item),
            _ => None,
        };
        // A branch that another worktree has checked out is opened there, which writes nothing.
        let opens = command == ids::SWITCH_BRANCH
            && branch
                .zip(self.session(cx))
                .is_some_and(|(item, session)| item.is_checked_out_elsewhere(Some(&session.checkout_path())));
        if !opens && self.not_offered(command, cx).is_some() {
            return false;
        }
        let sync = self.sync.borrow();
        match command {
            ids::SWITCH_BRANCH => {
                self.ready(cx) && self.can_use_branches(cx) && branch.is_none_or(|item| item.can_be_switched_to())
            }
            ids::NEW_BRANCH => self.ready_beside(Beside::NewBranch, cx) && self.can_use_branches(cx),
            ids::MERGE_BRANCH => self.can_edit_history(cx) && branch.is_none_or(|item| !item.item.is_current),
            ids::RESOLVE_DIVERGED => self.can_edit_history(cx) && self.is_diverged(cx),
            ids::DELETE_BRANCH => {
                self.ready(cx)
                    && self.can_use_branches(cx)
                    && branch.is_none_or(|item| !item.item.is_current && item.branch.worktree_path.is_none())
            }
            // Only reads, so a running write does not stand in its way. The current branch has nothing to show.
            ids::COMPARE_BRANCHES => {
                !self.is_opening(cx)
                    && self.session(cx).is_some_and(|session| session.status.head.is_some())
                    && branch.is_none_or(|item| !item.item.is_current)
            }
            // Only reads. A bare repository is searched in a commit.
            ids::FIND_IN_FILES => {
                !self.is_opening(cx)
                    && self.session(cx).is_some_and(|session| {
                        session.location.worktree_path.is_some() || session.status.head.is_some()
                    })
            }
            ids::NEW_WORKTREE => self.ready(cx),
            ids::LOCK_WORKTREE => self.ready(cx) && worktree.is_none_or(|item| WorktreeRules::can_lock(&item.tree)),
            ids::UNLOCK_WORKTREE => self.ready(cx) && worktree.is_none_or(|item| WorktreeRules::can_unlock(&item.tree)),
            ids::REMOVE_LEFT_WORKTREE => {
                self.ready(cx) && worktree.is_some_and(|item| item.left_of(HalfMadeKind::Worktree).is_some())
            }
            ids::OPEN_LEFT_FOLDER => {
                self.launcher.borrow().is_some()
                    && worktree.is_some_and(|item| item.left_of(HalfMadeKind::Unproven).is_some())
            }
            ids::MOVE_WORKTREE => self.ready(cx) && worktree.is_none_or(|item| WorktreeRules::can_move(&item.tree)),
            ids::DELETE_WORKTREE => self.ready(cx) && worktree.is_none_or(|item| WorktreeRules::can_delete(&item.tree)),
            ids::ADD_EXISTING | ids::CLONE | ids::INITIALIZE => !self.is_writing(cx),
            ids::REMOVE_REPOSITORY => {
                !self.is_writing(cx) && (matches!(row, Some(RowTarget::Repository(_))) || self.has_session(cx))
            }
            ids::REPOSITORY_SETTINGS => matches!(row, Some(RowTarget::Repository(item)) if !item.is_missing),
            ids::FETCH => self.ready_beside(Beside::Fetch, cx) && sync.can_fetch(),
            ids::PULL => self.ready(cx) && sync.can_pull(),
            ids::PUSH => self.ready(cx) && sync.can_push(),
            ids::REWRITE_REMOTE => self.ready(cx) && sync.can_rewrite(),
            ids::DOWNLOAD_LFS => self.ready(cx) && self.session(cx).is_some_and(|session| !session.location.is_bare),
            _ => false,
        }
    }

    /// Why `command` is disabled now (its tooltip), or `None`.
    pub fn blocked_reason(&self, command: &str, cx: &App) -> Option<String> {
        if let Some(reason) = self.not_offered(command, cx) {
            return Some(reason);
        }
        let sync = self.sync.borrow();
        match command {
            ids::SWITCH_BRANCH | ids::DELETE_BRANCH => self.branches_blocked(None, cx),
            ids::NEW_BRANCH => self.branches_blocked(Some(Beside::NewBranch), cx),
            ids::MERGE_BRANCH => self.branches_blocked(None, cx).or_else(|| {
                self.session(cx)
                    .is_some_and(|session| session.status.branch.is_none())
                    .then(|| "Switch to a branch to merge into it".to_string())
            }),
            ids::RESOLVE_DIVERGED => self.branches_blocked(None, cx),
            ids::COMPARE_BRANCHES => match self.session(cx) {
                None => Some("Open a repository first".into()),
                Some(_) if self.is_opening(cx) => Some("Wait for the checkout to open".into()),
                Some(session) => session.status.head.is_none().then(|| "This branch has no commits yet".into()),
            },
            ids::FIND_IN_FILES => match self.session(cx) {
                None => Some("Open a repository first".into()),
                Some(_) if self.is_opening(cx) => Some("Wait for the checkout to open".into()),
                Some(session) => (session.location.worktree_path.is_none() && session.status.head.is_none())
                    .then(|| "This repository has no commits yet".into()),
            },
            ids::NEW_WORKTREE
            | ids::LOCK_WORKTREE
            | ids::UNLOCK_WORKTREE
            | ids::REMOVE_LEFT_WORKTREE
            | ids::MOVE_WORKTREE
            | ids::DELETE_WORKTREE => self.not_ready_reason(cx),
            ids::REMOVE_REPOSITORY => {
                self.is_writing(cx).then(|| "Wait for the running Git operation to finish".to_string())
            }
            ids::FETCH => self.not_ready_for(Some(Beside::Fetch), cx).or_else(|| sync.fetch_blocked.clone()),
            ids::PULL => self.not_ready_reason(cx).or_else(|| sync.pull_blocked.clone()),
            ids::PUSH => self.not_ready_reason(cx).or_else(|| sync.push_blocked.clone()),
            ids::REWRITE_REMOTE => self.not_ready_reason(cx).or_else(|| sync.rewrite_blocked.clone()),
            ids::DOWNLOAD_LFS => self.not_ready_reason(cx).or_else(|| {
                self.session(cx)
                    .is_some_and(|session| session.location.is_bare)
                    .then(|| "A bare repository has no files".to_string())
            }),
            _ => None,
        }
    }
}

impl HeaderActions {
    /// C#: the constructor. Call `attach` once the entity exists.
    pub fn new(deps: HeaderDeps, cx: &mut Context<Self>) -> Self {
        let HeaderDeps {
            workspace,
            commands,
            dialogs,
            operations,
            settings,
            title,
            selectors,
            cache,
            sync,
            files,
            hooks,
            os,
        } = deps;
        let gates = HeaderGates::new(&workspace, &operations, sync);
        let close_guard = {
            let (operations, dialogs) = (operations.clone(), dialogs.clone());
            cx.new(|cx| CloseGuard::new(operations, Some(dialogs), cx))
        };
        let subscription = cx.subscribe(&workspace, |this, _, event: &WorkspaceEvent, cx| {
            if matches!(event, WorkspaceEvent::Opened) {
                this.on_opened(cx);
                this.look_for_large_files(cx);
            }
        });
        // (after every write: it may have left pointers, or filled them)
        let mut writing = false;
        let writes = cx.subscribe(&operations, move |this, _, event: &OperationEvent, cx| {
            let OperationEvent::StateChanged { writing: now } = *event else { return };
            match (std::mem::replace(&mut writing, now), now) {
                (false, true) => this.stop_large_files_look(),
                (true, false) => this.look_for_large_files(cx),
                _ => {}
            }
        });
        // (closing has no event of its own)
        let left = cx.observe(&workspace, |this, _, cx| this.leave_other_checkout(cx));
        Self {
            workspace,
            commands,
            dialogs,
            operations,
            settings,
            title,
            selectors,
            cache,
            gates,
            files,
            hooks,
            os,
            close_guard,
            pending_open: None,
            sign_in_engine: Rc::new(adapter::engine_for),
            _subscriptions: [subscription, writes, left],
            large_files_look: gpui::Task::ready(()),
            large_files_cancel: sgd_core::Cancel::new(),
            large_files_of: None,
            large_files_engine: super::header_actions_large_files::engine_look(),
        }
    }

    /// The platform's opener of folders.
    pub fn set_launcher(&mut self, launcher: Arc<dyn ShellLauncher>, cx: &mut Context<Self>) {
        *self.gates.launcher.borrow_mut() = Some(launcher);
        cx.notify();
    }

    /// Registers the command handlers (C#: `AttachRegistry`, `AttachWorktrees`, `AttachBranches`, `AttachSync`).
    pub fn attach(&self, cx: &mut Context<Self>) {
        self.answer_signing_questions(cx);
        let this = cx.weak_entity();
        let gates = self.gates.clone();
        type Run = fn(&mut HeaderActions, &mut Context<HeaderActions>);
        let table: [(&'static str, Run); 19] = [
            (ids::ADD_EXISTING, |this, cx| this.add_existing(cx)),
            (ids::CLONE, |this, cx| this.clone_repository(cx)),
            (ids::INITIALIZE, |this, cx| this.initialize(cx)),
            (ids::REMOVE_REPOSITORY, |this, cx| this.remove_repository(None, cx)),
            (ids::NEW_WORKTREE, |this, cx| this.new_worktree(None, cx)),
            (ids::LOCK_WORKTREE, |this, cx| this.lock_worktree(None, cx)),
            (ids::UNLOCK_WORKTREE, |this, cx| this.unlock_worktree(None, cx)),
            (ids::MOVE_WORKTREE, |this, cx| this.move_worktree(None, cx)),
            (ids::DELETE_WORKTREE, |this, cx| this.delete_worktree(None, cx)),
            (ids::REMOVE_LEFT_WORKTREE, |this, cx| this.remove_left_worktree(None, cx)),
            (ids::OPEN_LEFT_FOLDER, |this, cx| this.open_left_folder(None, cx)),
            (ids::SWITCH_BRANCH, |this, cx| this.switch_branch(None, cx)),
            (ids::NEW_BRANCH, |this, cx| this.new_branch(cx)),
            (ids::MERGE_BRANCH, |this, cx| this.merge_branch(None, cx)),
            (ids::DELETE_BRANCH, |this, cx| this.delete_branch(None, cx)),
            (ids::FETCH, |this, cx| this.fetch(cx)),
            (ids::PULL, |this, cx| this.pull(cx)),
            (ids::COMPARE_BRANCHES, |this, cx| this.compare_branch(None, cx)),
            (ids::FIND_IN_FILES, |this, cx| this.find_in_files(cx)),
        ];
        let more: [(&'static str, Run); 4] = [
            (ids::RESOLVE_DIVERGED, |this, cx| this.merge_upstream(cx)),
            (ids::PUSH, |this, cx| this.push(cx)),
            (ids::REWRITE_REMOTE, |this, cx| this.rewrite_remote(cx)),
            (ids::DOWNLOAD_LFS, |this, cx| this.download_large_files(cx)),
        ];
        let handlers: Vec<(&'static str, CommandHandler)> = table
            .into_iter()
            .chain(more)
            .map(|(id, run)| {
                let (target, when, reason) = (this.clone(), gates.clone(), gates.clone());
                let handler = CommandHandler::new(move |_, cx| {
                    target.update(cx, run).ok();
                })
                .when(move |cx| when.can_run(id, None, cx))
                .disabled_reason(move |cx| reason.blocked_reason(id, cx));
                (id, handler)
            })
            .collect();
        self.commands.update(cx, |commands, cx| {
            for (id, handler) in handlers {
                commands.set_handler(id, handler, cx);
            }
        });
    }

    /// The rule for closing the window while Git works (inconsistency 20).
    pub fn close_guard(&self) -> &Entity<CloseGuard> {
        &self.close_guard
    }

    pub fn gates(&self) -> &HeaderGates {
        &self.gates
    }

    /// The flyouts' rows run their actions through this (C#: `command.ExecuteAsync(item)`). Returns false when the
    /// command is not enabled for the row.
    pub fn run_row_action(&mut self, command: &str, row: RowTarget, cx: &mut Context<Self>) -> bool {
        if !self.gates.can_run(command, Some(&row), cx) {
            return false;
        }
        match (command, row) {
            (ids::SWITCH_BRANCH, RowTarget::Branch(item)) => self.switch_branch(Some(item), cx),
            (ids::MERGE_BRANCH, RowTarget::Branch(item)) => self.merge_branch(Some(item), cx),
            (ids::DELETE_BRANCH, RowTarget::Branch(item)) => self.delete_branch(Some(item), cx),
            (ids::COMPARE_BRANCHES, RowTarget::Branch(item)) => self.compare_branch(Some(item), cx),
            (ids::LOCK_WORKTREE, RowTarget::Worktree(item)) => self.lock_worktree(Some(item), cx),
            (ids::UNLOCK_WORKTREE, RowTarget::Worktree(item)) => self.unlock_worktree(Some(item), cx),
            (ids::MOVE_WORKTREE, RowTarget::Worktree(item)) => self.move_worktree(Some(item), cx),
            (ids::DELETE_WORKTREE, RowTarget::Worktree(item)) => self.delete_worktree(Some(item), cx),
            (ids::REMOVE_LEFT_WORKTREE, RowTarget::Worktree(item)) => self.remove_left_worktree(Some(item), cx),
            (ids::OPEN_LEFT_FOLDER, RowTarget::Worktree(item)) => self.open_left_folder(Some(item), cx),
            (ids::REMOVE_REPOSITORY, RowTarget::Repository(item)) => self.remove_repository(Some(item), cx),
            (ids::REPOSITORY_SETTINGS, RowTarget::Repository(item)) => {
                self.hooks.open_repository_settings(Some(item.entry.clone()), cx);
            }
            _ => return false,
        }
        true
    }

    /// "Compare branches" with the row's branch as the second side, or with the usual one.
    fn compare_branch(&mut self, row: Option<Arc<BranchItem>>, cx: &mut Context<Self>) {
        let two = row.map(|item| CompareSide::Branch(format!("refs/heads/{}", item.branch.name)));
        self.workspace.update(cx, |workspace, cx| workspace.open_compare(two, cx));
    }

    fn find_in_files(&mut self, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| workspace.open_find(cx));
    }

    pub(super) fn session(&self, cx: &App) -> Option<Rc<WorkspaceSession>> {
        self.workspace.read(cx).session().cloned()
    }

    /// The workspace's clock (C#: `_workspace.Time`), for a worker's progress.
    pub(super) fn clock(&self, cx: &App) -> Arc<dyn Clock> {
        self.workspace.read(cx).clock().clone()
    }

    /// A write that runs does not let one with `options` start.
    fn holds_off_start(&self, options: OperationOptions, cx: &App) -> bool {
        let tracker = self.operations.read(cx);
        match options.beside {
            Some(what) => tracker.holds_off(what).is_some(),
            None => tracker.is_writing(),
        }
    }

    pub(super) fn is_writing(&self, cx: &App) -> bool {
        self.operations.read(cx).is_writing()
    }

    /// [`Self::show_notice`], with what a row without room for it says instead.
    pub(super) fn show_shortened(&self, text: &str, short: Option<SharedString>, cx: &mut App) {
        self.show_notice(text, cx);
        if let Some(short) = short {
            self.operations.update(cx, |tracker, cx| tracker.shorten_notice(text, short, cx));
        }
    }

    pub(super) fn show_notice(&self, text: &str, cx: &mut App) {
        let text = SharedString::from(text.to_string());
        self.operations.update(cx, |tracker, cx| tracker.show_notice(Some(text), Vec::new(), cx));
    }

    pub(super) fn close_flyouts(&self, cx: &mut App) {
        self.selectors.close_flyouts(cx);
    }

    // ------------------------------------------------------------------ opening a checkout

    /// Opens `path` and shows `notice` once it is open (R32 footer after routing).
    pub fn open_with_notice(&mut self, path: &str, notice: &str, cx: &mut Context<Self>) {
        self.open_after_add(path, Some(notice.to_string()), SpeedUpAfterOpen::None, cx);
    }

    /// Opens `path`; once it is open shows `notice` and, when its repository was not in the list yet, speeds up Git
    /// for it: `Silent` (Add existing, Initialize) with the remembered answer and Undo in the notice, `Chosen` (Clone)
    /// as its checkbox said.
    pub(super) fn open_after_add(
        &mut self,
        path: &str,
        notice: Option<String>,
        speed_up: SpeedUpAfterOpen,
        cx: &mut Context<Self>,
    ) {
        let known = if speed_up == SpeedUpAfterOpen::None {
            HashSet::new()
        } else {
            self.settings
                .read(cx)
                .current()
                .recent
                .iter()
                .map(|entry| PathKeys::normalize(&entry.common_directory))
                .collect()
        };
        self.pending_open = Some(PendingOpen { path: path.to_string(), notice, speed_up, known });
        self.workspace.update(cx, |workspace, cx| workspace.open(Path::new(path), cx));
    }

    fn on_opened(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx) else { return };
        let Some(pending) = self.pending_open.take() else { return };
        let requested = std::path::absolute(&pending.path)
            .unwrap_or_else(|_| pending.path.clone().into())
            .to_string_lossy()
            .into_owned();
        let checkout = session.checkout_path();
        // A folder picked inside a checkout opens the checkout.
        let inside = PathKeys::same(Some(&requested), Some(&checkout))
            || PathKeys::normalize(&requested).starts_with(&format!(
                "{}{}",
                PathKeys::normalize(&checkout),
                std::path::MAIN_SEPARATOR
            ));
        if !inside {
            return;
        }
        if let Some(notice) = &pending.notice {
            self.show_notice(notice, cx);
        }
        let common = session.location.common_directory.to_string_lossy().into_owned();
        if pending.speed_up != SpeedUpAfterOpen::None && !pending.known.contains(&PathKeys::normalize(&common)) {
            self.hooks.speed_up_after_added(&session, pending.speed_up == SpeedUpAfterOpen::Silent, cx);
        }
    }

    // ------------------------------------------------------------------ checks around a write

    pub(super) fn same_checkout(&self, before: &WorkspaceSession, cx: &App) -> bool {
        self.session(cx).is_some_and(|now| {
            PathKeys::same(Some(&now.checkout_path()), Some(&before.checkout_path()))
                && PathKeys::same(
                    Some(&now.location.common_directory.to_string_lossy()),
                    Some(&before.location.common_directory.to_string_lossy()),
                )
        })
    }

    pub(super) fn same_repository(&self, before: &WorkspaceSession, cx: &App) -> bool {
        self.session(cx).is_some_and(|now| {
            PathKeys::same(
                Some(&now.location.common_directory.to_string_lossy()),
                Some(&before.location.common_directory.to_string_lossy()),
            )
        })
    }

    /// After a dialog: the checkout must still be open and nothing may be writing; says why otherwise.
    pub(super) fn can_still_write(&self, before: &WorkspaceSession, cx: &mut App) -> bool {
        self.can_still_start(before, OperationOptions::WRITE, cx)
    }

    /// `can_still_write` for a write that may start beside a download (`options`).
    pub(super) fn can_still_start(&self, before: &WorkspaceSession, options: OperationOptions, cx: &mut App) -> bool {
        if !self.same_checkout(before, cx) {
            self.show_notice(CHECKOUT_CHANGED, cx);
            return false;
        }
        if self.holds_off_start(options, cx) {
            self.show_notice(BLOCKED_BY_WRITE, cx);
            return false;
        }
        true
    }

    /// Replaces the engine the sign-in dialogs answer to (tests and renders use a fake: no network, no store).
    pub fn set_sign_in_engine(&mut self, engines: SignInEngines) {
        self.sign_in_engine = engines;
    }

    /// The sign-in flow of one operation on `git`.
    pub(crate) fn sign_in_flow(&self, git: &Git) -> Rc<SignInFlow> {
        Rc::new(SignInFlow::new((self.sign_in_engine)(git), self.dialogs.clone(), Some(self.settings.clone()), self.os))
    }

    /// The engine asks here for the passphrase of a signing key, whichever operation makes the commit.
    fn answer_signing_questions(&self, cx: &mut Context<Self>) {
        let (ask, questions) = signing_question::channel();
        self.workspace.read(cx).git().set_signing_question(ask);
        let dialogs = self.dialogs.clone();
        cx.spawn(async move |this, cx| {
            let flow = |cx: &mut AsyncApp| {
                this.read_with(cx, |this, cx| this.sign_in_flow(&this.workspace.read(cx).git())).ok()
            };
            signing_question::answer(questions, dialogs, flow, cx).await;
        })
        .detach();
    }

    /// As `run_write` for an operation that talks to a remote: when the network engine asks a question (an unknown
    /// SSH server, a passphrase, a sign-in, the Windows account, an untrusted certificate) the matching dialog opens
    /// over whatever is open, the answer goes to the engine and `attempt` runs again. Cancel in a dialog ends the
    /// operation as cancelled. After a dialog the same checkout must still be open (nothing else can write: this
    /// operation holds the write), or the operation stops with `CHECKOUT_CHANGED`. Nothing is retried on its own.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_write_with_sign_in(
        &mut self,
        text: impl Into<SharedString>,
        notice: Option<String>,
        options: OperationOptions,
        git: &Git,
        attempt: Arc<dyn Fn(OperationHandle) -> anyhow::Result<()> + Send + Sync>,
        after: Option<AfterWrite>,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let session = self.session(cx);
        if self.holds_off_start(options, cx) {
            self.show_notice(BLOCKED_BY_WRITE, cx);
            return Task::ready(false);
        }
        let text: SharedString = text.into();
        let tracker = self.operations.clone();
        let started = tracker.update(cx, |tracker, cx| {
            let started = tracker.start(text.clone(), options, cx);
            if let Err(error) = &started {
                tracker.report_error(OperationError::from_error(error, Some(&text)), cx);
            }
            started
        });
        let Ok(handle) = started else { return Task::ready(false) };
        let flow = self.sign_in_flow(git);
        let notice = notice.map(SharedString::from);
        cx.spawn(async move |this, cx| {
            let still_valid = {
                let (session, this) = (session.clone(), this.clone());
                move |cx: &mut AsyncApp| match &session {
                    Some(session) => this.update(cx, |this, cx| this.same_checkout(session, cx)).unwrap_or(false),
                    None => true,
                }
            };
            let asked = run_asking(Some(flow), tracker, handle, notice, &still_valid, attempt, cx).await;
            let (succeeded, checkout_changed, warning) = (asked.value.is_some(), asked.checkout_changed, asked.warning);
            this.update(cx, |this, cx| {
                this.after_write(session, succeeded, after, cx);
                if checkout_changed {
                    this.show_notice(CHECKOUT_CHANGED, cx);
                } else if let Some(warning) = &warning {
                    this.show_notice(warning, cx);
                }
            })
            .ok();
            succeeded
        })
    }

    /// Runs a write through the tracker, then (if the same repository is still open) re-reads the checkout in the
    /// background (which keeps the completion notice or the error) and the cached flyout rows; or runs `after`
    /// instead of the re-read when it succeeded (R32 `RunWriteAsync`). Resolves to whether the write succeeded.
    pub(super) fn run_write(
        &mut self,
        text: impl Into<SharedString>,
        notice: Option<String>,
        options: OperationOptions,
        work: impl FnOnce(OperationHandle) -> anyhow::Result<()> + Send + 'static,
        after: Option<AfterWrite>,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let session = self.session(cx);
        if self.holds_off_start(options, cx) {
            self.show_notice(BLOCKED_BY_WRITE, cx);
            return Task::ready(false);
        }
        let run =
            OperationTracker::run(&self.operations, text, options, notice.map(SharedString::from), cx, |handle| {
                let job = move || work(handle);
                async move { job() }
            });
        cx.spawn(async move |this, cx| {
            let succeeded = run.await.is_some();
            this.update(cx, |this, cx| this.after_write(session, succeeded, after, cx)).ok();
            succeeded
        })
    }

    fn after_write(
        &mut self,
        session: Option<Rc<WorkspaceSession>>,
        succeeded: bool,
        after: Option<AfterWrite>,
        cx: &mut Context<Self>,
    ) {
        match session {
            Some(session) if self.same_repository(&session, cx) && !self.workspace.read(cx).is_opening() => {
                self.selectors.invalidate_lists(cx);
                match after {
                    Some(after) if succeeded => after(self, cx),
                    _ => self.workspace.update(cx, |workspace, cx| workspace.refresh(true, cx)),
                }
            }
            None if succeeded => {
                if let Some(after) = after {
                    after(self, cx);
                }
            }
            _ => {}
        }
    }

    /// A short read the user waits for (branch list before a dialog): cancellable, reported, latest wins. `None` when
    /// it failed or was cancelled (the status row says so).
    pub(super) fn read_async<T: Send + 'static>(
        &self,
        text: &str,
        read: impl FnOnce(Cancel) -> anyhow::Result<T> + Send + 'static,
        cx: &mut App,
    ) -> Task<Option<T>> {
        OperationTracker::run(&self.operations, text.to_string(), OperationOptions::READ, None, cx, |handle| {
            let cancel = handle.cancel().clone();
            async move { read(cancel) }
        })
    }

    /// Reads what an open dialog needs behind it (the dialog opened at once with the cached data): off the UI thread,
    /// latest request wins, cancelled when the dialog closes, a muted line in the dialog only after 150 ms. The result
    /// is applied while the same checkout is open. A failed read, or one for a checkout that is no longer open, goes
    /// to `failed`; by default the dialog keeps the cached data (Git still rejects a real conflict when the user goes
    /// ahead, and the write checks the checkout again).
    #[allow(clippy::too_many_arguments)] // C#'s `LoadBehind` takes the same
    pub(super) fn load_behind<D, T, Fut>(
        &self,
        dialog: &Entity<D>,
        session: &WorkspaceSession,
        text: &str,
        read: impl FnOnce(Cancel) -> Fut,
        apply: impl FnOnce(&mut D, T, &mut Context<D>) + 'static,
        failed: Option<FailedBehind<D>>,
        cx: &mut App,
    ) where
        D: DialogModel,
        T: Send + 'static,
        Fut: std::future::Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        let workspace = self.workspace.downgrade();
        let (checkout, common) =
            (session.checkout_path(), session.location.common_directory.to_string_lossy().into_owned());
        let same = move |cx: &App| {
            workspace.upgrade().and_then(|workspace| workspace.read(cx).session().cloned()).is_some_and(|now| {
                PathKeys::same(Some(&now.checkout_path()), Some(&checkout))
                    && PathKeys::same(Some(&now.location.common_directory.to_string_lossy()), Some(&common))
            })
        };
        let failed = Rc::new(std::cell::RefCell::new(failed));
        let failed_read = failed.clone();
        dialog.update(cx, |dialog, cx| {
            drop(dialog.load_behind(
                text.to_string(),
                read,
                move |dialog, value, cx| {
                    if same(cx) {
                        apply(dialog, value, cx);
                    } else if let Some(failed) = failed.borrow_mut().take() {
                        failed(dialog, anyhow!(CHECKOUT_CHANGED), cx);
                    }
                },
                move |dialog, error, cx| {
                    if let Some(failed) = failed_read.borrow_mut().take() {
                        failed(dialog, error, cx);
                    }
                },
                cx,
            ));
        });
    }

    /// Runs a Core call with its progress shown on `handle` (Git's phase and percent). `transfer`: the operation moves
    /// data over the network (Cancel is offered until Core says it must finish). C#: `WithProgress`.
    pub(super) fn with_progress<R>(
        clock: &dyn Clock,
        handle: OperationHandle,
        subject: &str,
        transfer: bool,
        may_prompt: bool,
        work: impl FnOnce(&dyn Fn(Progress), &Cancel) -> anyhow::Result<R>,
    ) -> anyhow::Result<R> {
        let cancel = handle.cancel().clone();
        let progress = GitOperationProgress::new(clock, handle, subject, transfer, may_prompt, None);
        work(&|value| progress.report(value), &cancel)
    }
}

/// The location and Git a worker needs from a session.
pub(super) fn parts(session: &WorkspaceSession) -> (Git, RepositoryLocation) {
    (session.git.clone(), session.location.clone())
}
