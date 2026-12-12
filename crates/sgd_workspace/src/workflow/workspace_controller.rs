//! Port of `Workflow/WorkspaceController.cs`.
//!
//! Opens a checkout and owns the Changes, History and stash workflows. All methods are for the UI thread; Git, disk
//! and comparison work runs on workers (`cx.background_spawn`) and comes back through the task that started it.
//! Opening and refreshing are latest-request-wins (a replaced `Task` and a ticket number) and are reported through the
//! operation tracker.
//!
//! Deviations:
//! - C#'s `Opened` and `Refreshed` events and `View`/`Session` property changes are `WorkspaceEvent`s and
//!   `cx.notify()`; `Refreshed` says whether the status differs, and `RefreshStarted` and `ViewChanged` exist for the
//!   window's timing milestones (the bench).
//! - The controller hands each workflow the session (`set_session`) instead of the workflows reading their owner.
//! - Git discovery is a shared once-cell: `prepare` starts it on a worker, the open's worker waits for it. The start-up
//!   read's Git client is adopted, as in C#.
//! - Submodules: the controller owns `SubmoduleScan` (`submodules()`) and `SubmodulesWorkflow` (`submodule_list()`) as
//!   entities and wires them as C# does: each open and refresh lists the submodules on the worker (files only), hands
//!   them to the list, merges the scan's answers into the Changes lists and starts the scan; a submodule's session
//!   names its superproject. `SubmodulesWorkflow` never reads another entity, so the controller pushes the view and
//!   the stash pane's state to it (`view_changed`) and handles its `OpenListRequested` and `Closed` events (C#: the
//!   list called `_owner` directly).
//! - Not ported yet (seams): `UseGit`'s retired
//!   instances (the old Git is dropped), reopening a remembered workspace (`ReopenWorkspaceAsync`), the
//!   Changes comparison's prefetch, the alias follow-up on a settings change, and the stash stamp in the refresh
//!   baseline (Core has no `ReadStashStamp` yet; a stash made elsewhere shows at the next F5 or watched change).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::anyhow;
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Task};
use sgd_core::{
    Git, RepositoryLocation, RepositoryStamp, RepositoryStatus, SubmoduleCheckout, SubmoduleEntry, SuperprojectLink,
};

use super::submodule_scan::SubmoduleScanEvent;
use super::{
    ChangesWorkflow, CheckoutWatch, HistoryWorkflow, StartupRead, StashEvent, StashWorkflow, SubmoduleScan,
    SubmodulesEvent, SubmodulesWorkflow,
};
use crate::comparison::ComparisonService;
use crate::operations::{OperationEvent, OperationHandle, OperationOptions, OperationTracker};
use crate::platform::{FileWatcher, GitDiscovery};
use crate::settings::{PathKeys, RecentRepository, SettingsStore};
use crate::threading::{Clock, unless_cancelled};

/// C#: `WorkspaceView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkspaceView {
    #[default]
    Changes,
    History,
}

/// An open checkout: the Git client, its location and the last status read (C#: the `WorkspaceSession` record).
#[derive(Debug, Clone)]
pub struct WorkspaceSession {
    pub git: Git,
    pub location: RepositoryLocation,
    pub status: RepositoryStatus,
    pub repository_name: String,
    pub worktree_name: String,
    pub branch_name: String,
    pub main_path: String,
    /// The checkout is a submodule of that superproject (the title shows "platform › web" and the status row "Back to
    /// platform").
    pub superproject: Option<SuperprojectLink>,
}

impl WorkspaceSession {
    /// C#: `CreateSession`.
    pub fn new(
        git: Git,
        location: RepositoryLocation,
        status: RepositoryStatus,
        main: String,
        alias: Option<&str>,
    ) -> WorkspaceSession {
        let worktree_name = WorkspaceController::name(&display(location.command_directory()));
        let branch_name = match (&status.branch, &status.head) {
            (Some(branch), _) => branch.clone(),
            (None, Some(head)) if head.len() >= 8 => format!("Detached at {}", &head[..8]),
            _ => "No branch".to_string(),
        };
        WorkspaceSession {
            git,
            location,
            status,
            repository_name: WorkspaceController::caption_of(alias, &main),
            worktree_name,
            branch_name,
            main_path: main,
            superproject: None,
        }
    }

    /// The same session as a submodule of `superproject` (C#: the `Superproject` argument of `CreateSession`).
    pub fn with_superproject(mut self, superproject: Option<SuperprojectLink>) -> WorkspaceSession {
        self.superproject = superproject;
        self
    }

    /// The checkout's folder as the user knows it (without Windows' `\\?\` prefix).
    pub fn checkout_path(&self) -> String {
        display(self.location.command_directory())
    }

    pub fn is_detached(&self) -> bool {
        self.status.branch.is_none()
    }

    /// The same checkout with a newer status (a refresh).
    fn with_status(&self, status: RepositoryStatus) -> WorkspaceSession {
        let alias = (self.repository_name != WorkspaceController::name(&self.main_path))
            .then_some(self.repository_name.as_str());
        WorkspaceSession::new(self.git.clone(), self.location.clone(), status, self.main_path.clone(), alias)
            .with_superproject(self.superproject.clone())
    }
}

/// Every submodule of the checkout for the row and the list (files only), and the initialized ones whose content the
/// status left out, for the "changed inside" scan. C#: `ListSubmodules`.
fn list_submodules(
    git: &Git,
    location: &RepositoryLocation,
    status: &RepositoryStatus,
) -> (Vec<SubmoduleEntry>, Vec<SubmoduleCheckout>) {
    let entries = git.list_submodules(location).unwrap_or_default();
    let scan = if status.submodule_content {
        Vec::new()
    } else {
        entries.iter().filter_map(SubmoduleEntry::checkout).collect()
    };
    (entries, scan)
}

/// A path as shown: Windows' verbatim prefix removed.
pub fn display(path: &Path) -> String {
    let text = path.display().to_string();
    match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(text),
    }
}

/// C#: `Opened`, `Refreshed` and the property changes the window's milestones follow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceEvent {
    /// The checkout's lists are applied (the "usable" milestone).
    Opened,
    /// Opening failed (the message the status row shows).
    OpenFailed(String),
    /// A refresh started (`background`: an automatic one).
    RefreshStarted { background: bool },
    /// A refresh applied its status; `changed`: the status differs from the one shown.
    Refreshed { changed: bool },
    /// The view switched.
    ViewChanged(WorkspaceView),
}

/// The state a status read started from: the watcher's sequence, the repository stamp (HEAD, index, references,
/// configuration, worktrees, FETCH_HEAD) and the stash stamp. C#: `Baseline`.
#[derive(Debug, Clone, PartialEq)]
struct Baseline {
    git_directory: PathBuf,
    sequence: u64,
    stamp: RepositoryStamp,
    stash: String,
}

impl Baseline {
    fn read(git: &Git, location: &RepositoryLocation, sequence: u64) -> Baseline {
        Baseline {
            git_directory: location.git_directory.clone(),
            sequence,
            stamp: git.read_repository_stamp(location),
            stash: git.read_stash_stamp(location),
        }
    }
}

type GitSlot = Arc<OnceLock<Option<Git>>>;

/// What an open's worker hands the UI thread.
struct OpenRead {
    session: WorkspaceSession,
    unstaged: Vec<Arc<super::FileItem>>,
    staged: Vec<Arc<super::FileItem>>,
    /// Every submodule the index records (for the row and the list), and the initialized ones to scan.
    entries: Vec<SubmoduleEntry>,
    scan: Vec<SubmoduleCheckout>,
    remember: bool,
}

/// C#: `WorkspaceController`.
pub struct WorkspaceController {
    discovery: Arc<dyn GitDiscovery>,
    /// Times the app's waits (the sign-in hint of a transfer). C#: `Time`.
    clock: Arc<dyn Clock>,
    operations: Entity<OperationTracker>,
    settings: Entity<SettingsStore>,
    comparisons: Arc<ComparisonService>,
    changes: Entity<ChangesWorkflow>,
    history: Entity<HistoryWorkflow>,
    stashes: Entity<StashWorkflow>,
    submodule_scan: Entity<SubmoduleScan>,
    submodule_list: Entity<SubmodulesWorkflow>,
    watch: Arc<CheckoutWatch>,
    git: Option<GitSlot>,
    startup: Option<Arc<StartupRead>>,
    session: Option<Rc<WorkspaceSession>>,
    view: WorkspaceView,
    is_opening: bool,
    git_missing: bool,
    generation: u64,
    opening: Option<OperationHandle>,
    open_ticket: u64,
    open_task: Option<Task<()>>,
    refresh_ticket: u64,
    refresh_task: Option<Task<()>>,
    refresh_operation: Option<OperationHandle>,
    check_ticket: u64,
    check_task: Option<Task<()>>,
    warm_up_task: Option<Task<()>>,
    discovery_task: Option<Task<()>>,
    baseline: Option<Baseline>,
    refreshes_skipped: u32,
    _subscriptions: Vec<gpui::Subscription>,
}

impl EventEmitter<WorkspaceEvent> for WorkspaceController {}

/// C#: `WarmUp`'s delay.
pub const WARM_UP_DELAY: Duration = Duration::from_millis(1500);

impl WorkspaceController {
    pub fn new(
        discovery: Arc<dyn GitDiscovery>,
        operations: Entity<OperationTracker>,
        settings: Entity<SettingsStore>,
        comparisons: Option<Arc<ComparisonService>>,
        watcher: Option<Arc<dyn FileWatcher>>,
        clock: Arc<dyn Clock>,
        cx: &mut Context<Self>,
    ) -> Self {
        let comparisons = comparisons.unwrap_or_default();
        let changes = cx.new(|cx| ChangesWorkflow::new(comparisons.clone(), cx));
        let history = {
            let operations = operations.clone();
            let comparisons = comparisons.clone();
            cx.new(|cx| HistoryWorkflow::new(operations, comparisons, cx))
        };
        let stashes = {
            let (operations, changes, comparisons) = (operations.clone(), changes.clone(), comparisons.clone());
            cx.new(|cx| StashWorkflow::new(operations, changes, comparisons, cx))
        };
        let watch = CheckoutWatch::new(watcher);
        let submodule_scan = cx.new(|_| {
            let mut scan = SubmoduleScan::new();
            scan.set_watch(watch.clone());
            scan
        });
        let submodule_list = {
            let scan = submodule_scan.clone();
            cx.new(|_| SubmodulesWorkflow::new(scan))
        };
        changes.update(cx, |changes, _| changes.attach_submodules(submodule_list.clone()));
        // Every write the app runs counts as a change, whatever the watcher has delivered yet.
        let subscriptions = vec![
            cx.subscribe(&operations, |this, _, event, _| {
                let OperationEvent::StateChanged { writing } = event;
                if *writing {
                    this.watch.mark_changed();
                }
            }),
            // The stash pane takes the Changes lists' place: the active comparison follows it, and the stash list
            // opened from History switches to the Changes view first.
            cx.subscribe(&stashes, |this, _, event: &StashEvent, cx| match event {
                StashEvent::ChangesViewRequested => this.set_view(WorkspaceView::Changes, cx),
                StashEvent::PageChanged => {
                    // The stash pane and the Submodules list take the same place: the detail follows whichever
                    // shows (C#: `Stashes.OpenList` closes the list first).
                    let stash_open = this.stashes.read(cx).is_open();
                    let view = this.view;
                    this.submodule_list.update(cx, |list, cx| {
                        if stash_open {
                            list.close(cx);
                        }
                        list.view_changed(view, stash_open, cx);
                    });
                    cx.notify();
                }
                _ => {}
            }),
            cx.subscribe(&submodule_scan, |this, _, event: &SubmoduleScanEvent, cx| match event {
                SubmoduleScanEvent::Changed => this.on_submodules_changed(cx),
                SubmoduleScanEvent::Settled => this.decide_opened_clean(cx),
            }),
            cx.subscribe(&submodule_list, |this, _, event: &SubmodulesEvent, cx| match event {
                // C#: `OpenList` closes the stash pane, keeps a clean checkout from switching to History and shows
                // the Changes tab.
                SubmodulesEvent::OpenListRequested => {
                    this.stashes.update(cx, |stashes, cx| stashes.close(cx));
                    this.changes.update(cx, |changes, _| changes.keep_view());
                    if this.view != WorkspaceView::Changes {
                        this.set_view(WorkspaceView::Changes, cx);
                    }
                }
                // C#: `Close` reveals the Changes comparison again.
                SubmodulesEvent::Closed => {
                    if this.view == WorkspaceView::Changes {
                        this.changes.update(cx, |changes, cx| changes.reveal(cx));
                    }
                }
                SubmodulesEvent::TargetChanged | SubmodulesEvent::ListApplied => {}
            }),
        ];
        WorkspaceController {
            discovery,
            clock,
            operations,
            settings,
            comparisons,
            changes,
            history,
            stashes,
            submodule_scan,
            submodule_list,
            watch,
            git: None,
            startup: None,
            session: None,
            view: WorkspaceView::Changes,
            is_opening: false,
            git_missing: false,
            generation: 0,
            opening: None,
            open_ticket: 0,
            open_task: None,
            refresh_ticket: 0,
            refresh_task: None,
            refresh_operation: None,
            check_ticket: 0,
            check_task: None,
            warm_up_task: None,
            discovery_task: None,
            baseline: None,
            refreshes_skipped: 0,
            _subscriptions: subscriptions,
        }
    }

    pub fn operations(&self) -> &Entity<OperationTracker> {
        &self.operations
    }

    pub fn settings(&self) -> &Entity<SettingsStore> {
        &self.settings
    }

    pub fn comparisons(&self) -> &Arc<ComparisonService> {
        &self.comparisons
    }

    pub fn changes(&self) -> &Entity<ChangesWorkflow> {
        &self.changes
    }

    pub fn history(&self) -> &Entity<HistoryWorkflow> {
        &self.history
    }

    /// The repository's stashes, shown inside the Changes tab.
    pub fn stashes(&self) -> &Entity<StashWorkflow> {
        &self.stashes
    }

    /// "Changed inside" of the open checkout's submodules, read after each status (the Changes rows' captions).
    /// C#: `Submodules`.
    pub fn submodules(&self) -> &Entity<SubmoduleScan> {
        &self.submodule_scan
    }

    /// The open checkout's submodules as sub-repositories: the Submodules row and list, and a submodule's detail.
    /// C#: `SubmoduleList`.
    pub fn submodule_list(&self) -> &Entity<SubmodulesWorkflow> {
        &self.submodule_list
    }

    /// The open checkout's file-system change signal (`refresh_if_changed`).
    pub fn watch(&self) -> &Arc<CheckoutWatch> {
        &self.watch
    }

    /// Activation refreshes that found nothing changed and read nothing (tests, self-checks).
    pub fn refreshes_skipped(&self) -> u32 {
        self.refreshes_skipped
    }

    /// The comparison the user sees: History's, the open stash's (the stash pane covers the Changes lists), or the
    /// Changes comparison (C#: `ActiveComparison`).
    pub fn active_comparison(&self, cx: &gpui::App) -> Entity<super::ComparisonWorkflow> {
        match self.view {
            WorkspaceView::History => self.history.read(cx).comparison().clone(),
            WorkspaceView::Changes if self.stashes.read(cx).is_open() => self.stashes.read(cx).comparison().clone(),
            WorkspaceView::Changes => self.changes.read(cx).comparison().clone(),
        }
    }

    pub fn session(&self) -> Option<&Rc<WorkspaceSession>> {
        self.session.as_ref()
    }

    pub fn has_session(&self) -> bool {
        self.session.is_some()
    }

    pub fn view(&self) -> WorkspaceView {
        self.view
    }

    pub fn is_opening(&self) -> bool {
        self.is_opening
    }

    /// Discovery found no Git (the Welcome view says so and where to get it).
    pub fn git_missing(&self) -> bool {
        self.git_missing
    }

    /// Changes on every open and refresh; part of the selectors' repository stamp.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The first open adopts `startup` (started from `main`) when it opens the same checkout. Call before `prepare`.
    pub fn use_startup_read(&mut self, startup: Arc<StartupRead>) {
        if self.git.is_none() {
            self.startup = Some(startup);
        }
    }

    /// Starts Git discovery early so it overlaps window creation. When the last discovery found no Git, it looks again,
    /// so a Git installed while the app runs is found by the next action without a restart.
    pub fn prepare(&mut self, cx: &mut Context<Self>) {
        if self.git.as_ref().is_some_and(|slot| matches!(slot.get(), Some(None))) {
            self.git = None;
            self.startup = None;
        }
        if self.git.is_some() {
            return;
        }
        let slot: GitSlot = Arc::default();
        self.git = Some(slot.clone());
        if self.startup.is_some() {
            // The start-up read runs discovery: its Git client becomes this workspace's (see `open`).
            return;
        }
        let discovery = self.discovery.clone();
        let found = cx.background_spawn({
            let slot = slot.clone();
            async move { slot.get_or_init(|| discover(discovery.as_ref())).is_none() }
        });
        self.discovery_task = Some(cx.spawn(async move |this, cx| {
            let missing = found.await;
            this.update(cx, |this, cx| {
                if this.git.as_ref().is_some_and(|current| Arc::ptr_eq(current, &slot)) && this.git_missing != missing {
                    this.git_missing = missing;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Settings chose another Git executable (`None`: back to discovery): later reads use it, and the open checkout is
    /// reopened with it (R32 recreated its Git instance on Save). C#: `UseGit`. The previous instance is dropped, not
    /// retired: Core's helpers stop with the last clone of it.
    pub fn use_git(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        let slot: GitSlot = Arc::default();
        self.git = Some(slot.clone());
        self.startup = None;
        let discovery = self.discovery.clone();
        let found = cx.background_spawn({
            let slot = slot.clone();
            async move {
                slot.get_or_init(|| match path {
                    Some(path) => Some(Git::with_executable(PathBuf::from(path))),
                    None => discover(discovery.as_ref()),
                })
                .is_none()
            }
        });
        self.discovery_task = Some(cx.spawn(async move |this, cx| {
            let missing = found.await;
            this.update(cx, |this, cx| {
                if this.git.as_ref().is_some_and(|current| Arc::ptr_eq(current, &slot)) && this.git_missing != missing {
                    this.git_missing = missing;
                    cx.notify();
                }
            })
            .ok();
        }));
        if let Some(session) = self.session.clone()
            && !self.is_opening
        {
            self.open(Path::new(&session.checkout_path()), cx);
        }
    }

    /// The clock of the app's waits (tests pass a manual one). C#: `Time`.
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    /// C#: `GetGitAsync`. The Git client for actions that run without an open checkout (Initialize, Clone); discovery
    /// runs on a worker and is shared with `open`. `None`: Git was not found.
    pub fn git(&mut self, cx: &mut Context<Self>) -> Task<Option<Git>> {
        self.prepare(cx);
        let slot = self.git.clone().unwrap_or_default();
        let discovery = self.discovery.clone();
        cx.background_spawn(async move { slot.get_or_init(|| discover(discovery.as_ref())).clone() })
    }

    /// Opens a checkout (latest request wins). Cancel in the status row stops it.
    pub fn open(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.prepare(cx);
        self.open_ticket += 1;
        let ticket = self.open_ticket;
        self.cancel_refresh(cx);
        self.set_opening(true, cx);
        if let Some(previous) = self.opening.take() {
            self.operations.update(cx, |tracker, cx| tracker.complete(previous.id(), None, Vec::new(), cx));
        }
        let text = format!("Opening {}…", Self::name(&display(path)));
        let operation = self.operations.update(cx, |tracker, cx| tracker.start(text, OperationOptions::READ, cx)).ok();
        let cancel = operation.as_ref().map(|operation| operation.cancel().clone());
        self.opening = operation;
        if self.session.is_none() {
            self.changes.update(cx, |changes, cx| changes.show_opening_state(cx));
        }
        let slot = self.git.clone().unwrap_or_default();
        let discovery = self.discovery.clone();
        let startup = self.startup.clone();
        let watch = self.watch.clone();
        let recent: Vec<RecentRepository> = self.settings.read(cx).current().recent.clone();
        let path = path.to_path_buf();
        let read = cx.background_spawn(async move {
            let full = std::path::absolute(&path).unwrap_or(path);
            let (git, location, status) = match startup.as_ref().and_then(|startup| startup.take(&full)) {
                // The first open reuses the read `main` started for the same checkout (StartupRead).
                Some(early) => {
                    let early = early?;
                    let _ = slot.set(Some(early.git.clone()));
                    (early.git, early.location, early.status)
                }
                None => {
                    let git = slot
                        .get_or_init(|| discover(discovery.as_ref()))
                        .clone()
                        .ok_or_else(|| anyhow!("Git was not found. Install Git 2.36 or later."))?;
                    let location = git.open(&full)?;
                    // The watcher starts while the status is read.
                    watch.watch(&location);
                    let status = git.status(&location)?;
                    (git, location, status)
                }
            };
            watch.watch(&location);
            let (unstaged, staged) = ChangesWorkflow::build_lists(&status);
            let (entries, scan) = list_submodules(&git, &location, &status);
            // A submodule's checkout names its superproject (files only), for the title and the way back.
            let superproject = location.worktree_path.as_ref().and_then(|tree| git.find_superproject(tree));
            // A linked worktree of a registered repository takes the repository's caption and main path; otherwise
            // the main checkout is the folder holding the common .git directory.
            let common = location.common_directory.to_string_lossy().into_owned();
            let full_text = full.to_string_lossy().into_owned();
            let registered = recent
                .iter()
                .find(|entry| {
                    PathKeys::same(Some(&entry.checkout_path), Some(&full_text))
                        || PathKeys::same(Some(&entry.main_path), Some(&full_text))
                })
                .or_else(|| recent.iter().find(|entry| PathKeys::same(Some(&entry.common_directory), Some(&common))))
                .filter(|_| superproject.is_none());
            // A submodule's Git directory is under the superproject's .git/modules: its own folder is its main path.
            let main = match (&superproject, &location.worktree_path) {
                (Some(_), Some(tree)) => display(tree),
                _ => registered
                    .map(|entry| entry.main_path.clone())
                    .filter(|main| !main.is_empty())
                    .unwrap_or_else(|| Self::main_path_of(&location)),
            };
            let alias = registered.and_then(|entry| entry.alias.clone());
            let remember = superproject.is_none();
            let session =
                WorkspaceSession::new(git, location, status, main, alias.as_deref()).with_superproject(superproject);
            anyhow::Ok(OpenRead { session, unstaged, staged, entries, scan, remember })
        });
        self.open_task = Some(cx.spawn(async move |this, cx| {
            let outcome = unless_cancelled(read, cancel).await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if ticket != this.open_ticket {
                    return;
                }
                match outcome {
                    None => this.open_cancelled(cx),
                    Some(Err(error)) => this.open_failed(&error, cx),
                    Some(Ok(read)) => this.apply_opened(read, cx),
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn set_opening(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.is_opening != value {
            self.is_opening = value;
            cx.notify();
        }
    }

    fn open_cancelled(&mut self, cx: &mut Context<Self>) {
        self.open_task = None;
        self.set_opening(false, cx);
        if let Some(operation) = self.opening.take() {
            self.operations.update(cx, |tracker, cx| tracker.cancelled(operation.id(), cx));
        }
        if self.session.is_none() {
            self.changes.update(cx, |changes, cx| changes.show_welcome_state(cx));
        }
    }

    fn open_failed(&mut self, error: &anyhow::Error, cx: &mut Context<Self>) {
        self.set_opening(false, cx);
        if self.git.as_ref().is_some_and(|slot| matches!(slot.get(), Some(None))) && !self.git_missing {
            self.git_missing = true;
            cx.notify();
        }
        if let Some(operation) = self.opening.take() {
            self.operations.update(cx, |tracker, cx| tracker.fail_with(operation.id(), error, cx));
        }
        if self.session.is_none() {
            self.changes.update(cx, |changes, cx| changes.show_welcome_state(cx));
        }
        cx.emit(WorkspaceEvent::OpenFailed(format!("{error:#}")));
    }

    fn apply_opened(&mut self, read: OpenRead, cx: &mut Context<Self>) {
        let OpenRead { session, mut unstaged, mut staged, entries, scan, remember } = read;
        let session = Rc::new(session);
        self.generation += 1;
        if self.git_missing {
            self.git_missing = false;
        }
        let previous = self.session.replace(session.clone());
        self.release(previous.as_deref(), Some(&session), cx);
        self.set_opening(false, cx);
        if let Some(operation) = self.opening.take() {
            self.operations.update(cx, |tracker, cx| tracker.complete(operation.id(), None, Vec::new(), cx));
        }
        let changes_view = self.view == WorkspaceView::Changes;
        self.history.update(cx, |history, cx| {
            history.reset(cx);
            history.set_session(Some(session.clone()), cx);
        });
        self.stashes.update(cx, |stashes, cx| stashes.opened(Some(session.clone()), cx));
        let current = self.changes.read(cx).unstaged().clone();
        self.submodule_list.update(cx, |list, cx| list.apply(session.clone(), entries, current, cx));
        self.merge_inside(&session, &mut unstaged, &mut staged, cx);
        self.changes.update(cx, |changes, cx| {
            changes.set_visible(changes_view);
            changes.load(Some(session.clone()), unstaged, staged, changes_view, true, cx);
        });
        // Started on the worker already; a newer open may have watched another checkout meanwhile.
        self.watch.watch(&session.location);
        self.baseline = None;
        self.submodule_scan.update(cx, |scanner, cx| scanner.scan(&session, true, Some(scan), cx));
        if self.view == WorkspaceView::History {
            self.history.update(cx, |history, cx| history.enter(cx));
        }
        // C#: `ChangesWorkflow.OnOpened`: a clean checkout with commits opens in History (R32); with submodules, once
        // their answers are known.
        self.decide_opened_clean(cx);
        cx.notify();
        cx.emit(WorkspaceEvent::Opened);
        if remember {
            let main = session.main_path.clone();
            let location = session.location.clone();
            self.settings.update(cx, |settings, cx| {
                if settings.remember_recent(&location, &main) {
                    cx.notify();
                }
            });
        }
        self.warm_up(&session, cx);
        // After the lists: the stash row is not on the path to the first usable frame.
        self.stashes.update(cx, |stashes, cx| stashes.read(session.clone(), cx));
    }

    /// Re-reads the status of the open checkout (F5, after writes, or automatically with `background`) and applies
    /// it keeping the selection and the shown comparison when unchanged.
    pub fn refresh(&mut self, background: bool, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        if self.is_opening {
            return;
        }
        self.cancel_refresh(cx);
        self.refresh_ticket += 1;
        let ticket = self.refresh_ticket;
        self.generation += 1;
        if !background {
            // F5 reads what can change without a commit ID changing (a push, a new branch) again.
            self.submodule_list.update(cx, |list, _| list.forget());
        }
        let options = if background { OperationOptions::BACKGROUND_READ } else { OperationOptions::READ };
        let operation =
            self.operations.update(cx, |tracker, cx| tracker.start("Refreshing changes…", options, cx)).ok();
        let cancel = operation.as_ref().map(|operation| operation.cancel().clone());
        self.refresh_operation = operation;
        cx.emit(WorkspaceEvent::RefreshStarted { background });
        let (git, location) = (session.git.clone(), session.location.clone());
        let watch = self.watch.clone();
        let read = cx.background_spawn(async move {
            // What the read starts from: an unchanged signal and stamps later mean this status is still Git's answer.
            let sequence = watch.sequence();
            let before = watch.is_watching(&location).then(|| Baseline::read(&git, &location, sequence));
            let status = git.status(&location)?;
            // Kept only when nothing moved during the read: a stamp that changed meanwhile leaves the next activation
            // to read again.
            let baseline = before.filter(|before| *before == Baseline::read(&git, &location, sequence));
            let (unstaged, staged) = ChangesWorkflow::build_lists(&status);
            let (entries, scan) = list_submodules(&git, &location, &status);
            anyhow::Ok((status, baseline, unstaged, staged, entries, scan))
        });
        self.refresh_task = Some(cx.spawn(async move |this, cx| {
            let outcome = unless_cancelled(read, cancel).await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if ticket != this.refresh_ticket {
                    return;
                }
                this.refresh_task = None;
                let operation = this.refresh_operation.take();
                let current = this.session.as_ref().is_some_and(|current| Rc::ptr_eq(current, &session));
                match outcome {
                    None => {
                        if let Some(operation) = operation {
                            this.operations.update(cx, |tracker, cx| tracker.cancelled(operation.id(), cx));
                        }
                    }
                    Some(Err(error)) => {
                        if let Some(operation) = operation {
                            this.operations.update(cx, |tracker, cx| {
                                if current {
                                    tracker.fail_with(operation.id(), &error, cx);
                                } else {
                                    tracker.complete(operation.id(), None, Vec::new(), cx);
                                }
                            });
                        }
                    }
                    Some(Ok((status, baseline, unstaged, staged, entries, scan))) => {
                        if let Some(operation) = operation {
                            this.operations
                                .update(cx, |tracker, cx| tracker.complete(operation.id(), None, Vec::new(), cx));
                        }
                        if current {
                            this.apply_refreshed(
                                &session,
                                status,
                                baseline,
                                (unstaged, staged),
                                (entries, scan),
                                background,
                                cx,
                            );
                        }
                    }
                }
            })
            .ok();
        }));
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_refreshed(
        &mut self,
        session: &Rc<WorkspaceSession>,
        status: RepositoryStatus,
        baseline: Option<Baseline>,
        lists: (Vec<Arc<super::FileItem>>, Vec<Arc<super::FileItem>>),
        submodules: (Vec<SubmoduleEntry>, Vec<SubmoduleCheckout>),
        background: bool,
        cx: &mut Context<Self>,
    ) {
        let (mut unstaged, mut staged) = lists;
        let (entries, scan) = submodules;
        let changed = status != session.status;
        let next = Rc::new(session.with_status(status));
        self.session = Some(next.clone());
        if changed {
            cx.notify();
        }
        self.baseline = baseline;
        let changes_view = self.view == WorkspaceView::Changes;
        let current = self.changes.read(cx).unstaged().clone();
        self.submodule_list.update(cx, |list, cx| list.apply(next.clone(), entries, current, cx));
        self.merge_inside(&next, &mut unstaged, &mut staged, cx);
        self.changes
            .update(cx, |changes, cx| changes.load(Some(next.clone()), unstaged, staged, changes_view, false, cx));
        // F5 reads every submodule again; an automatic refresh reads only those that may have changed.
        self.submodule_scan.update(cx, |scanner, cx| scanner.scan(&next, !background, Some(scan), cx));
        self.history.update(cx, |history, cx| {
            history.set_session(Some(next.clone()), cx);
            if !changes_view {
                history.enter(cx);
            }
        });
        cx.emit(WorkspaceEvent::Refreshed { changed });
        // Stashes belong to the repository: a stash made in another worktree or a terminal shows after a refresh.
        self.stashes.update(cx, |stashes, cx| stashes.read(next, cx));
    }

    /// A newer open or refresh replaces the running refresh: its operation ends now (C# completes it when the stale
    /// result arrives).
    fn cancel_refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_task = None;
        self.refresh_ticket += 1;
        if let Some(operation) = self.refresh_operation.take() {
            self.operations.update(cx, |tracker, cx| tracker.complete(operation.id(), None, Vec::new(), cx));
        }
    }

    /// The window was activated again: refreshes in the background, unless nothing changed since the last status
    /// read (watched all along, no event, no write, the same stamps); then no Git process starts. F5 always reads.
    pub fn refresh_if_changed(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        if self.is_opening {
            return;
        }
        let Some(baseline) = self.baseline.clone().filter(|baseline| {
            PathKeys::same(
                Some(&baseline.git_directory.to_string_lossy()),
                Some(&session.location.git_directory.to_string_lossy()),
            ) && self.watch.is_watching(&session.location)
                && self.watch.sequence() == baseline.sequence
        }) else {
            self.refresh(true, cx);
            return;
        };
        self.check_ticket += 1;
        let ticket = self.check_ticket;
        let refreshes = self.refresh_ticket;
        let watch = self.watch.clone();
        let check = cx.background_spawn({
            let session = session.clone_parts();
            async move {
                Baseline::read(&session.0, &session.1, baseline.sequence) == baseline
                    && watch.sequence() == baseline.sequence
            }
        });
        self.check_task = Some(cx.spawn(async move |this, cx| {
            let unchanged = check.await;
            this.update(cx, |this, cx| {
                // Something else refreshed meanwhile (F5, a write), or the checkout changed: nothing to add.
                if ticket != this.check_ticket
                    || !this.session.as_ref().is_some_and(|current| Rc::ptr_eq(current, &session))
                    || this.refresh_ticket != refreshes
                {
                    return;
                }
                if unchanged {
                    this.refreshes_skipped += 1;
                } else {
                    this.refresh(true, cx);
                }
            })
            .ok();
        }));
    }

    /// Closes the open checkout and returns to the welcome state: pending opens and refreshes are cancelled and the
    /// lists, history and comparisons are cleared.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.open_task = None;
        self.open_ticket += 1;
        self.cancel_refresh(cx);
        if let Some(operation) = self.opening.take() {
            self.operations.update(cx, |tracker, cx| tracker.complete(operation.id(), None, Vec::new(), cx));
        }
        self.set_opening(false, cx);
        let Some(closed) = self.session.take() else { return };
        self.generation += 1;
        self.history.update(cx, |history, cx| {
            history.reset(cx);
            history.set_session(None, cx);
        });
        self.stashes.update(cx, |stashes, cx| stashes.opened(None, cx));
        self.submodule_scan.update(cx, |scan, cx| scan.reset(None, cx));
        self.submodule_list.update(cx, |list, cx| list.reset(cx));
        self.watch.stop();
        self.baseline = None;
        self.release(Some(&closed), None, cx);
        self.changes.update(cx, |changes, cx| changes.close(cx));
        cx.notify();
    }

    pub fn set_view(&mut self, view: WorkspaceView, cx: &mut Context<Self>) {
        // A bare repository has no working files, so no Changes view (PARITY §1).
        if view == self.view
            || view == WorkspaceView::Changes && self.session.as_ref().is_some_and(|session| session.location.is_bare)
        {
            return;
        }
        self.view = view;
        cx.notify();
        let changes_view = view == WorkspaceView::Changes;
        self.changes.update(cx, |changes, _| changes.set_visible(changes_view));
        self.stashes.update(cx, |stashes, _| stashes.set_changes_view(changes_view));
        let stash_open = self.stashes.read(cx).is_open();
        self.submodule_list.update(cx, |list, cx| list.view_changed(view, stash_open, cx));
        if view == WorkspaceView::History {
            let comparison = self.changes.read(cx).comparison().clone();
            comparison.update(cx, |comparison, cx| comparison.suspend(ChangesWorkflow::COMPARISON_PLACEHOLDER, cx));
            let comparison = self.stashes.read(cx).comparison().clone();
            comparison.update(cx, |comparison, cx| comparison.suspend(StashWorkflow::FILE_PLACEHOLDER, cx));
            self.history.update(cx, |history, cx| history.enter(cx));
        } else {
            self.history.update(cx, |history, cx| history.leave(cx));
            if self.stashes.read(cx).is_open() {
                self.stashes.update(cx, |stashes, cx| stashes.reveal(cx));
            } else {
                self.changes.update(cx, |changes, cx| changes.reveal(cx));
            }
        }
        cx.emit(WorkspaceEvent::ViewChanged(view));
    }

    /// The lists with the submodules known to have changes inside, from the scan's answers so far.
    fn merge_inside(
        &self,
        session: &WorkspaceSession,
        unstaged: &mut Vec<Arc<super::FileItem>>,
        staged: &mut Vec<Arc<super::FileItem>>,
        cx: &App,
    ) {
        let scan = self.submodule_scan.read(cx);
        let inside = scan.changed_inside_for(&session.location);
        if !inside.is_empty() {
            (*unstaged, *staged) = ChangesWorkflow::build_lists_with_inside(
                &session.status,
                inside,
                scan.inside_counts_for(&session.location),
            );
        }
    }

    /// Submodule answers arrived: the lists show them (the status itself is unchanged). C#: `OnSubmodulesChanged`.
    fn on_submodules_changed(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        if self.is_opening {
            return;
        }
        let current = self.changes.read(cx).unstaged().clone();
        self.submodule_list.update(cx, |list, cx| list.inside_changed(current, cx));
        let (mut unstaged, mut staged) = ChangesWorkflow::build_lists(&session.status);
        self.merge_inside(&session, &mut unstaged, &mut staged, cx);
        let changes_view = self.view == WorkspaceView::Changes;
        self.changes.update(cx, |changes, cx| changes.load_captions(Some(session), unstaged, staged, changes_view, cx));
    }

    /// C#: `ChangesWorkflow.OnOpened`: a clean checkout with commits opens in History (R32), unless the user did
    /// something meanwhile. Submodules with changes inside arrive after the status: it waits for the scan to settle
    /// (`SubmoduleScanEvent::Settled` asks again).
    fn decide_opened_clean(&mut self, cx: &mut Context<Self>) {
        if !self.changes.read(cx).opened_clean_pending() || self.submodule_scan.read(cx).is_busy() {
            return;
        }
        let clean = self.changes.update(cx, |changes, _| changes.take_opened_clean());
        let count = {
            let changes = self.changes.read(cx);
            changes.unstaged().len() + changes.staged().len()
        };
        let head = self.session.as_ref().is_some_and(|session| session.status.head.is_some());
        if clean && self.view == WorkspaceView::Changes && head && count == 0 {
            self.set_view(WorkspaceView::History, cx);
        }
    }

    /// After a checkout opens: at idle, Core starts the History helpers (`Git::warm_up`) so the first History
    /// selection is cheap. Optional and idempotent; a newer open drops it.
    fn warm_up(&mut self, session: &WorkspaceSession, cx: &mut Context<Self>) {
        let (git, location) = (session.git.clone(), session.location.clone());
        self.warm_up_task = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(WARM_UP_DELAY).await;
            cx.background_spawn(async move { git.warm_up(&location) }).await;
        }));
    }

    /// The UI left `previous`: when `next` is another repository (or nothing), Core stops that repository's helpers
    /// and closes its handles; another worktree of the same repository keeps them. Off the UI thread.
    fn release(
        &mut self,
        previous: Option<&WorkspaceSession>,
        next: Option<&WorkspaceSession>,
        cx: &mut Context<Self>,
    ) {
        let Some(previous) = previous else { return };
        if let Some(next) = next
            && PathKeys::same(
                Some(&previous.location.common_directory.to_string_lossy()),
                Some(&next.location.common_directory.to_string_lossy()),
            )
        {
            return;
        }
        let (git, location) = (previous.git.clone(), previous.location.clone());
        cx.background_spawn(async move { git.close_repository(&location) }).detach();
    }

    /// The main checkout (Git's first worktree): the folder holding `.git`, or the bare repository itself.
    pub fn main_path_of(location: &RepositoryLocation) -> String {
        let common = &location.common_directory;
        let main = if common.file_name().is_some_and(|name| name.eq_ignore_ascii_case(".git")) {
            common.parent().map(Path::to_path_buf).unwrap_or_else(|| location.command_directory().clone())
        } else {
            common.clone()
        };
        display(&main)
    }

    /// A repository's caption: its alias if set, else the main checkout's folder name (PARITY §1).
    pub fn caption_of(alias: Option<&str>, main: &str) -> String {
        match alias {
            Some(alias) if !alias.is_empty() => alias.to_string(),
            _ => Self::name(main),
        }
    }

    /// The last part of a path (the path itself when it has none).
    pub fn name(path: &str) -> String {
        let trimmed = path.trim_end_matches(['/', '\\']);
        let name = trimmed.rsplit(['/', '\\']).next().unwrap_or("");
        if name.is_empty() { path.to_string() } else { name.to_string() }
    }
}

impl WorkspaceSession {
    fn clone_parts(&self) -> (Git, RepositoryLocation) {
        (self.git.clone(), self.location.clone())
    }
}

/// Finds Git with the platform's discovery (C#: `new GitRepository(path)` from `IGitDiscovery.FindGit`).
fn discover(discovery: &dyn GitDiscovery) -> Option<Git> {
    discovery.find_git().map(|path| Git::with_executable(PathBuf::from(path)))
}
