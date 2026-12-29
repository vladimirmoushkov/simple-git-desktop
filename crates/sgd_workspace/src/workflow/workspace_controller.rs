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
//! - There is no Git discovery: the controller holds one `Git` (the built-in engine in the app, `Git::native`; a test
//!   passes the Git it drives) and nothing looks for, chooses or warms a Git executable. The start-up read's client is
//!   adopted, as in C#.
//! - Submodules: the controller owns `SubmoduleScan` (`submodules()`) and `SubmodulesWorkflow` (`submodule_list()`) as
//!   entities and wires them as C# does: each open and refresh lists the submodules on the worker (files only), hands
//!   them to the list, merges the scan's answers into the Changes lists and starts the scan; a submodule's session
//!   names its superproject. `SubmodulesWorkflow` never reads another entity, so the controller pushes the view and
//!   the stash pane's state to it (`view_changed`) and handles its `OpenListRequested` and `Closed` events (C#: the
//!   list called `_owner` directly).
//! - `ReopenWorkspaceAsync` has no counterpart: C# spared a remembered checkout a Git process, and the built-in engine
//!   opens a new and a remembered one alike, without one. Nor has the prefetch of the first comparison, which bridged
//!   Git's start in the same way: it is read as soon as the lists are applied.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Task};
use sgd_core::{
    Git, RepositoryLocation, RepositoryStamp, RepositoryStatus, SubmoduleCheckout, SubmoduleEntry, SuperprojectLink,
    WriteKind,
};

use super::submodule_scan::SubmoduleScanEvent;
use super::{
    ChangesWorkflow, CheckoutWatch, CompareEvent, CompareSide, CompareWorkflow, FindCommit, FindEvent, FindWorkflow,
    HistoryEvent, HistoryWorkflow, Remembered, StartupRead, StashEvent, StashWorkflow, SubmoduleScan, SubmodulesEvent,
    SubmodulesWorkflow,
};
use crate::comparison::ComparisonService;
use crate::operations::{OperationError, OperationEvent, OperationHandle, OperationOptions, OperationTracker};
use crate::platform::FileWatcher;
use crate::settings::{PathKeys, RecentRepository, SettingsStore};
use crate::threading::{Clock, TimerHandle, unless_cancelled};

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
    /// The alias, or the main checkout's folder name. It changes in place when the alias does (`follow_alias`): the
    /// checkout is the same one, so nothing that was read for this session is read again.
    repository_name: std::cell::RefCell<String>,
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
            repository_name: WorkspaceController::caption_of(alias, &main).into(),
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

    /// Why `write` is not offered in this repository (the built-in engine only reads it), or `None`.
    pub fn write_blocked(&self, write: WriteKind) -> Option<String> {
        self.git.write_blocked(&self.location, write).map(str::to_string)
    }

    /// The repository's name in the title bar, the window's title and the messages: its alias, or its folder's name.
    pub fn repository_name(&self) -> String {
        self.repository_name.borrow().clone()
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
        let name = self.repository_name();
        WorkspaceSession::new(self.git.clone(), self.location.clone(), status, self.main_path.clone(), Some(&name))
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

/// Reasons with which the next status reads find the repository busy. Empty except in tests
/// ([`WorkspaceController::find_busy_next`]): a real one is a race with a program that writes, which no test can time, or
/// a file that Windows lets another program hold.
type BusyReads = Arc<std::sync::Mutex<std::collections::VecDeque<String>>>;

/// What the status row says of a busy reading that is planned again.
pub(crate) const BUSY_IN_SHORT: &str = "Another program is using this repository. Reading again shortly.";

/// For tests: which of the other readings find the repository busy next.
#[derive(Clone, Default)]
pub(crate) struct BusyReadings(Arc<std::sync::Mutex<Vec<&'static str>>>);

impl BusyReadings {
    /// The answer of a busy repository if this reading of `what` is to find it so.
    pub(crate) fn check(&self, what: &'static str) -> anyhow::Result<()> {
        let mut planned = self.0.lock().expect("not poisoned");
        let Some(at) = planned.iter().position(|planned| *planned == what) else { return Ok(()) };
        planned.remove(at);
        let reason = "the file of a branch is in use".into();
        Err(anyhow::Error::new(sgd_core::Busy { operation: what.into(), reason }))
    }
}

/// How long after a busy read the next one is made; the last one repeats. A program that only reads a file (a virus
/// scanner) changes nothing, so no watcher would ask again.
const ASK_AGAIN_AFTER: [std::time::Duration; 4] = [
    std::time::Duration::from_secs(2),
    std::time::Duration::from_secs(5),
    std::time::Duration::from_secs(15),
    std::time::Duration::from_secs(30),
];

/// What of the open checkout is older than a reading that found it busy, and when it is read again.
#[derive(Default)]
struct BusyState {
    status: bool,
    /// The branches or the worktrees (the header reads them).
    lists: bool,
    /// The remotes, which the sync button waits for (the header reads them, too).
    remotes: bool,
    /// How many readings have been planned since everything was last read.
    asked: usize,
    timer: Option<(TimerHandle, Task<()>)>,
    /// A reading beside the refresh's (History, the sync card, the composer) asked for another refresh: it reads again
    /// when that is done.
    readers: bool,
    /// The error that the status row shows for it.
    said: Option<String>,
}

/// The status for an open or a refresh: read again only where the checkout's watch saw a change since the last one
/// (`Git::status_since`; the design note `speedup-native`, 3.3), and in full when the watch cannot vouch for the rest
/// (not running yet, lost events, a network drive, another index or HEAD). The answer is the full read's either way.
/// `full_refresh` lists the repositories whose "Refresh from file changes" is turned off (read on the UI thread):
/// those are always read in full.
fn read_status(
    git: &Git,
    watch: &CheckoutWatch,
    location: &RepositoryLocation,
    full_refresh: &[String],
    busy: &BusyReads,
) -> anyhow::Result<RepositoryStatus> {
    if let Some(reason) = busy.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pop_front() {
        return Err(anyhow::Error::new(sgd_core::Busy { operation: "status".into(), reason }));
    }
    let common = location.common_directory.to_string_lossy();
    if full_refresh.iter().any(|off| PathKeys::same(Some(off.as_str()), Some(&common))) {
        return git.status_or_refusal(location);
    }
    git.status_since_or_refusal(location, &watch.journal_for_status(location))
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

/// What an open's worker hands the UI thread.
struct OpenRead {
    session: WorkspaceSession,
    unstaged: Vec<Arc<super::FileItem>>,
    staged: Vec<Arc<super::FileItem>>,
    /// Every submodule the index records (for the row and the list), and the initialized ones to scan.
    entries: Vec<SubmoduleEntry>,
    scan: Vec<SubmoduleCheckout>,
    remember: bool,
    /// Opened without the changes because a file was held.
    busy: bool,
}

/// C#: `WorkspaceController`.
pub struct WorkspaceController {
    /// The Git every read and write of this workspace goes through.
    git: Git,
    /// Times the app's waits (the sign-in hint of a transfer). C#: `Time`.
    clock: Arc<dyn Clock>,
    operations: Entity<OperationTracker>,
    settings: Entity<SettingsStore>,
    comparisons: Arc<ComparisonService>,
    changes: Entity<ChangesWorkflow>,
    history: Entity<HistoryWorkflow>,
    stashes: Entity<StashWorkflow>,
    compare: Entity<CompareWorkflow>,
    find: Entity<FindWorkflow>,
    /// Of Changes, the stash pane, History and "Compare branches" (see `all_comparisons`).
    all_comparisons: [Entity<super::ComparisonWorkflow>; 4],
    submodule_scan: Entity<SubmoduleScan>,
    submodule_list: Entity<SubmodulesWorkflow>,
    watch: Arc<CheckoutWatch>,
    busy_reads: BusyReads,
    busy: BusyState,
    /// Like `busy_reads`, for the header's reading of the branches.
    busy_lists: std::sync::atomic::AtomicUsize,
    busy_remotes: std::sync::atomic::AtomicUsize,
    /// For tests: how often the person has asked for a read.
    asked_anew: usize,
    /// For tests: the same for the other readings.
    busy_readings: BusyReadings,
    window_active: bool,
    startup: Option<Arc<StartupRead>>,
    session: Option<Rc<WorkspaceSession>>,
    view: WorkspaceView,
    is_opening: bool,
    generation: u64,
    opening: Option<OperationHandle>,
    /// The folder that is opening by itself at the start: nobody chose it, so a failure has to name it.
    opening_remembered: Option<PathBuf>,
    open_ticket: u64,
    open_task: Option<Task<()>>,
    refresh_ticket: u64,
    refresh_task: Option<Task<()>>,
    refresh_operation: Option<OperationHandle>,
    check_ticket: u64,
    check_task: Option<Task<()>>,
    baseline: Option<Baseline>,
    refreshes_skipped: u32,
    /// The notice about files the status left out is on the status row (and goes when they are read again).
    unread_notice: bool,
    _subscriptions: Vec<gpui::Subscription>,
}

impl EventEmitter<WorkspaceEvent> for WorkspaceController {}

impl WorkspaceController {
    pub fn new(
        git: Git,
        operations: Entity<OperationTracker>,
        settings: Entity<SettingsStore>,
        comparisons: Option<Arc<ComparisonService>>,
        watcher: Option<Arc<dyn FileWatcher>>,
        clock: Arc<dyn Clock>,
        cx: &mut Context<Self>,
    ) -> Self {
        let comparisons = comparisons.unwrap_or_default();
        let changes = cx.new(|cx| ChangesWorkflow::new(comparisons.clone(), cx));
        let busy_readings = BusyReadings::default();
        let history = {
            let operations = operations.clone();
            let comparisons = comparisons.clone();
            let busy_readings = busy_readings.clone();
            cx.new(|cx| HistoryWorkflow::new(operations, comparisons, busy_readings, cx))
        };
        cx.subscribe(&history, |this, _, event: &HistoryEvent, cx| {
            if matches!(event, HistoryEvent::ReadBusy) {
                this.read_again_later(cx);
            }
        })
        .detach();
        let stashes = {
            let (operations, changes, comparisons) = (operations.clone(), changes.clone(), comparisons.clone());
            cx.new(|cx| StashWorkflow::new(operations, changes, comparisons, cx))
        };
        let compare = {
            let (operations, comparisons) = (operations.clone(), comparisons.clone());
            let busy_readings = busy_readings.clone();
            cx.new(|cx| CompareWorkflow::new(operations, comparisons, busy_readings, cx))
        };
        cx.subscribe(&compare, |this, compare, event: &CompareEvent, cx| match event {
            // History was left for the page: it is shown again when the page closes.
            CompareEvent::PageChanged => {
                let open = compare.read(cx).is_open() || this.find.read(cx).is_open();
                if !open && this.view == WorkspaceView::History && this.session.is_some() {
                    this.history.update(cx, |history, cx| history.enter(cx));
                }
                cx.notify();
            }
            CompareEvent::ReadBusy => this.read_again_later(cx),
            _ => {}
        })
        .detach();
        let find = {
            let operations = operations.clone();
            cx.new(|cx| FindWorkflow::new(operations, cx))
        };
        cx.subscribe(&find, |this, find, event: &FindEvent, cx| {
            // History was left for the page: it is shown again when the page closes.
            if *event == FindEvent::PageChanged {
                let open = find.read(cx).is_open() || this.compare.read(cx).is_open();
                if !open && this.view == WorkspaceView::History && this.session.is_some() {
                    this.history.update(cx, |history, cx| history.enter(cx));
                }
                cx.notify();
            }
        })
        .detach();
        let all_comparisons = [
            changes.read(cx).comparison().clone(),
            stashes.read(cx).comparison().clone(),
            history.read(cx).comparison().clone(),
            compare.read(cx).comparison().clone(),
        ];
        let watch = CheckoutWatch::new(watcher);
        watch.on_packs_change({
            let git = git.clone();
            move |objects| git.release_objects(objects)
        });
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
            cx.observe(&settings, |this, _, cx| this.follow_alias(cx)),
            cx.subscribe(&operations, |this, _, event, _| {
                if matches!(event, OperationEvent::StateChanged { writing: true }) {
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
            git,
            clock,
            operations,
            settings,
            comparisons,
            changes,
            history,
            stashes,
            compare,
            find,
            all_comparisons,
            submodule_scan,
            submodule_list,
            watch,
            busy_reads: BusyReads::default(),
            busy: BusyState::default(),
            busy_lists: Default::default(),
            busy_remotes: Default::default(),
            asked_anew: 0,
            busy_readings,
            window_active: true,
            startup: None,
            session: None,
            view: WorkspaceView::Changes,
            is_opening: false,
            generation: 0,
            opening: None,
            opening_remembered: None,
            open_ticket: 0,
            open_task: None,
            refresh_ticket: 0,
            refresh_task: None,
            refresh_operation: None,
            check_ticket: 0,
            check_task: None,
            baseline: None,
            refreshes_skipped: 0,
            unread_notice: false,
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

    /// The page "Compare branches", which covers History.
    pub fn compare(&self) -> &Entity<CompareWorkflow> {
        &self.compare
    }

    /// The page "Find in files", which covers History.
    pub fn find(&self) -> &Entity<FindWorkflow> {
        &self.find
    }

    /// Opens "Find in files" in the History tab.
    pub fn open_find(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref() else { return };
        // A bare repository has no files on the disk: the commit that History shows is searched, or the newest one.
        let commit = session.location.worktree_path.is_none().then(|| {
            let shown = self.history.read(cx).selected_commit();
            let shown = shown.map(|item| FindCommit { id: item.commit.id.clone(), subject: item.subject.to_string() });
            shown.or_else(|| session.status.head.clone().map(|id| FindCommit { id, subject: String::new() }))
        });
        let commit = commit.flatten();
        if session.location.worktree_path.is_none() && commit.is_none() {
            return;
        }
        self.compare.update(cx, |compare, cx| compare.close(cx));
        let history_shown = self.view == WorkspaceView::History;
        if history_shown {
            self.history.update(cx, |history, cx| history.leave(cx));
        }
        self.find.update(cx, |find, cx| find.open(commit, cx));
        if !history_shown {
            self.switch_view(WorkspaceView::History, false, cx);
        }
    }

    /// Opens "Compare branches" in the History tab: the checked-out branch against `two` (None: the one whose history is
    /// shown, else the usual one).
    pub fn open_compare(&mut self, two: Option<CompareSide>, cx: &mut Context<Self>) {
        if !self.session.as_ref().is_some_and(|session| session.status.head.is_some()) {
            return;
        }
        // (what the search found stays for the next time)
        self.find.update(cx, |find, cx| find.close(cx));
        let mut two = two;
        if self.view == WorkspaceView::History {
            if two.is_none() && !self.compare.read(cx).is_open() {
                let history = self.history.read(cx);
                two = history.shown_branch().filter(|_| history.is_other_branch()).map(CompareSide::of);
            }
            self.history.update(cx, |history, cx| history.leave(cx));
        } else {
            self.switch_view(WorkspaceView::History, true, cx);
        }
        self.compare.update(cx, |compare, cx| compare.open(two, cx));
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

    /// Every comparison of the workspace: that of Changes, of the stash pane, of History and of "Compare branches".
    /// What belongs to all of them goes through this list, and `active_comparison` picks from it: a new page with a
    /// comparison is added here and is then known everywhere.
    pub fn all_comparisons(&self) -> &[Entity<super::ComparisonWorkflow>; 4] {
        &self.all_comparisons
    }

    /// The comparison the user sees: History's, or that of "Compare branches" while the page covers it; the open
    /// stash's (the stash pane covers the Changes lists), or the Changes comparison (C#: `ActiveComparison`).
    pub fn active_comparison(&self, cx: &gpui::App) -> Entity<super::ComparisonWorkflow> {
        let [changes, stash, history, compare] = &self.all_comparisons;
        let shown = match self.view {
            WorkspaceView::History if self.compare.read(cx).is_open() => compare,
            WorkspaceView::History => history,
            WorkspaceView::Changes if self.stashes.read(cx).is_open() => stash,
            WorkspaceView::Changes => changes,
        };
        shown.clone()
    }

    /// Why `write` is not offered in the open repository (the built-in engine only reads it), or `None`.
    pub fn write_blocked(&self, write: WriteKind) -> Option<String> {
        self.session()?.write_blocked(write)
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

    /// Changes on every open and refresh; part of the selectors' repository stamp.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// For tests: the next status reads, of an open or a refresh, find the repository busy for these reasons.
    #[doc(hidden)]
    pub fn find_busy_next(&self, reasons: &[&str]) {
        let mut reads = self.busy_reads.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        reads.extend(reasons.iter().map(ToString::to_string));
    }

    /// For tests: how often the person has asked for a read, which waits anew for a held file.
    #[doc(hidden)]
    pub fn asked_anew(&self) -> usize {
        self.asked_anew
    }

    /// For tests: how many of those reads have not been made.
    #[doc(hidden)]
    pub fn busy_reads_left(&self) -> usize {
        self.busy_reads.lock().unwrap_or_else(std::sync::PoisonError::into_inner).len()
    }

    /// The window has the keyboard or lost it: a busy checkout is read again only while it has it.
    pub fn set_window_active(&mut self, active: bool) {
        self.window_active = active;
    }

    /// The header read the branches and the worktrees; `busy`: it could not read one of them for that reason.
    pub fn lists_read(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.busy.lists = busy;
        if busy {
            self.ask_again_later(cx);
        } else {
            self.settle_busy(cx);
        }
    }

    /// The same for its reading of the remotes.
    pub fn remotes_read(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.busy.remotes = busy;
        if busy {
            self.ask_again_later(cx);
        } else {
            self.settle_busy(cx);
        }
    }

    /// Something shown is older than a reading that found the checkout busy.
    fn is_behind(&self) -> bool {
        self.busy.status || self.busy.lists || self.busy.remotes || self.busy.readers
    }

    /// One of the other readings found the checkout busy and keeps what it shows: a refresh is planned as after a busy
    /// one, and it reads again when that is done. Nothing is said in the status row.
    pub fn read_again_later(&mut self, cx: &mut Context<Self>) {
        self.busy.readers = true;
        self.ask_again_later(cx);
    }

    /// For tests: the next reading of this kind finds the repository busy.
    #[doc(hidden)]
    pub fn find_reading_busy_next(&self, what: &'static str) {
        self.busy_readings.0.lock().expect("not poisoned").push(what);
    }

    pub(crate) fn busy_readings(&self) -> BusyReadings {
        self.busy_readings.clone()
    }

    /// Plans the next reading of a busy checkout, unless one is planned.
    fn ask_again_later(&mut self, cx: &mut Context<Self>) {
        if self.busy.timer.is_some() {
            return;
        }
        let delay = ASK_AGAIN_AFTER[self.busy.asked.min(ASK_AGAIN_AFTER.len() - 1)];
        self.busy.asked += 1;
        self.arm(delay, cx);
    }

    fn arm(&mut self, delay: std::time::Duration, cx: &mut Context<Self>) {
        let (fire, fired) = futures::channel::oneshot::channel::<()>();
        let timer = self.clock.timer(
            delay,
            Box::new(move || {
                let _ = fire.send(());
            }),
        );
        let wait = cx.spawn(async move |this, cx| {
            if fired.await.is_ok() {
                this.update(cx, |this, cx| this.ask_again(delay, cx)).ok();
            }
        });
        self.busy.timer = Some((timer, wait));
    }

    /// For tests: the next readings of the branches find the repository busy.
    #[doc(hidden)]
    pub fn find_lists_busy_next(&self, readings: usize) {
        self.busy_lists.fetch_add(readings, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether this reading of the branches is one of those.
    pub(crate) fn takes_busy_list_read(&self) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        self.busy_lists.try_update(SeqCst, SeqCst, |left| left.checked_sub(1)).is_ok()
    }

    /// For tests: the next readings of the remotes find the repository busy.
    #[doc(hidden)]
    pub fn find_remotes_busy_next(&self, readings: usize) {
        self.busy_remotes.fetch_add(readings, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether this reading of the remotes is one of those.
    pub(crate) fn takes_busy_remote_read(&self) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        self.busy_remotes.try_update(SeqCst, SeqCst, |left| left.checked_sub(1)).is_ok()
    }

    fn ask_again(&mut self, delay: std::time::Duration, cx: &mut Context<Self>) {
        self.busy.timer = None;
        // (in the background: the activation reads, see `refresh_if_changed`)
        if !self.is_behind() || !self.window_active {
            return;
        }
        // A running write or read is not disturbed; what it finds decides.
        let operations = self.operations.read(cx);
        if self.is_opening || self.refresh_task.is_some() || (operations.is_writing() && !operations.is_downloading()) {
            self.arm(delay, cx);
            return;
        }
        self.refresh(true, cx);
    }

    /// Everything has been read: nothing is planned any more, and the reason leaves the status row.
    fn settle_busy(&mut self, cx: &mut Context<Self>) {
        if self.is_behind() {
            return;
        }
        let said = std::mem::take(&mut self.busy).said;
        if said.is_some() {
            self.operations.update(cx, |tracker, cx| {
                if tracker.error().map(|error| &error.details) == said.as_ref() {
                    tracker.dismiss_error(cx);
                }
            });
        }
    }

    /// The first open adopts `startup` (started from `main`) when it opens the same checkout. Call before `prepare`.
    pub fn use_startup_read(&mut self, startup: Arc<StartupRead>) {
        self.startup = Some(startup);
    }

    /// The clock of the app's waits (tests pass a manual one). C#: `Time`.
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    /// The Git client for actions that run without an open checkout (Initialize, Clone). C#: `GetGitAsync`.
    pub fn git(&self) -> Git {
        self.git.clone()
    }

    /// Opens the remembered checkout that the start-up read looks for (`StartupRead::first_remembered`), if it was given
    /// one. Until its folder has answered the workspace is opening, and Cancel leads to the welcome state; whatever is
    /// opened meanwhile wins. None left of the list: the welcome state.
    pub fn open_remembered(&mut self, cx: &mut Context<Self>) {
        let Some(startup) = self.startup.clone() else { return };
        let told = match startup.remembered() {
            Remembered::Nothing => return,
            Remembered::Found(path) => return self.open_found(&path, cx),
            Remembered::Looking(told) => told,
        };
        let (ticket, cancel) = self.begin_open("Opening the last repository…".into(), cx);
        self.open_task = Some(cx.spawn(async move |this, cx| {
            let found = unless_cancelled(told, cancel).await;
            this.update(cx, |this, cx| {
                if ticket != this.open_ticket {
                    return;
                }
                match found {
                    None => this.open_cancelled(cx),
                    Some(Ok(Some(path))) => this.open_found(&path, cx),
                    Some(_) => this.nothing_opened(cx),
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn open_found(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.open(path, cx);
        self.opening_remembered = Some(path.to_path_buf());
    }

    /// Opens a checkout (latest request wins). Cancel in the status row stops it.
    pub fn open(&mut self, path: &Path, cx: &mut Context<Self>) {
        let (ticket, cancel) = self.begin_open(operation_text(&display(path)), cx);
        let own = self.git.clone();
        let startup = self.startup.clone();
        let watch = self.watch.clone();
        let busy_reads = self.busy_reads.clone();
        let busy_cancel = cancel.clone();
        let recent: Vec<RecentRepository> = self.settings.read(cx).current().recent.clone();
        let full_refresh = self.settings.read(cx).current().refresh_from_file_changes_off.clone();
        let path = path.to_path_buf();
        let read = cx.background_spawn(crate::threading::guarded_read(async move {
            let full = std::path::absolute(&path).unwrap_or(path);
            let fresh = || {
                let git = own.clone();
                let location = git.open(&full)?;
                // The watcher starts while the status is read.
                watch.watch(&location);
                let status = read_status(&git, &watch, &location, &full_refresh, &busy_reads)?;
                anyhow::Ok((git, location, status))
            };
            // The first open reuses the read `main` started for the same checkout (StartupRead).
            let first = match startup.as_ref().and_then(|startup| startup.take(&full)) {
                Some(early) => early.map(|early| (early.git, early.location, early.status)),
                None => fresh(),
            };
            // A checkout another program is writing at that moment (Busy) is read once more after a pause, so the
            // open is not lost to a race. If it is still busy and only the index or packed-refs is held, the checkout opens
            // with its branch and no changes, saying why; otherwise the failure says "try again".
            let second = match first {
                Err(error) if sgd_core::busy(&error).is_some() => retry_when_busy(
                    Err(error),
                    OPEN_BUSY_PAUSE,
                    || busy_cancel.as_ref().is_some_and(|token| token.is_cancelled()),
                    fresh,
                ),
                other => other,
            };
            let mut busy = false;
            let (git, location, status) = match second {
                Err(error) if sgd_core::busy(&error).is_some() => {
                    let git = own.clone();
                    let Ok(location) = git.open(&full) else { return Err(error) };
                    let status = git.status_without_changes(&location, error)?;
                    busy = true;
                    (git, location, status)
                }
                other => other?,
            };
            watch.watch(&location);
            let (mut unstaged, mut staged) = ChangesWorkflow::build_lists(&status);
            super::FileItem::block_writes(&git, &location, &mut unstaged, &mut staged);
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
            anyhow::Ok(OpenRead { session, unstaged, staged, entries, scan, remember, busy })
        }));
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

    /// What every opening begins with: it replaces the one before it and is shown as `text`. Its ticket and its Cancel.
    fn begin_open(&mut self, text: String, cx: &mut Context<Self>) -> (u64, Option<sgd_core::Cancel>) {
        self.open_ticket += 1;
        self.opening_remembered = None;
        self.cancel_refresh(cx);
        self.busy = BusyState::default();
        self.set_opening(true, cx);
        if let Some(previous) = self.opening.take() {
            self.operations.update(cx, |tracker, cx| tracker.complete(previous.id(), None, Vec::new(), cx));
        }
        self.opening = self.operations.update(cx, |tracker, cx| tracker.start(text, OperationOptions::READ, cx)).ok();
        if self.session.is_none() {
            self.changes.update(cx, |changes, cx| changes.show_opening_state(cx));
        }
        (self.open_ticket, self.opening.as_ref().map(|operation| operation.cancel().clone()))
    }

    /// A changed alias (Repository settings) reaches everything that names the open repository at once, not at the next
    /// open. C#: `OnSettingsChanged`.
    fn follow_alias(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let common = session.location.common_directory.to_string_lossy();
        let name = {
            let recent = &self.settings.read(cx).current().recent;
            let entry = recent.iter().find(|entry| PathKeys::same(Some(&entry.common_directory), Some(&common)));
            Self::caption_of(entry.and_then(|entry| entry.alias.as_deref()), &session.main_path)
        };
        if session.repository_name.replace(name.clone()) != name {
            cx.notify();
        }
    }

    /// The files the status could not read exactly are named on the status row; the notice goes when there are none.
    fn show_unread_notice(&mut self, status: &RepositoryStatus, cx: &mut Context<Self>) {
        let text = unread_notice(status);
        if text.is_none() && !self.unread_notice {
            return;
        }
        self.unread_notice = text.is_some();
        self.operations.update(cx, |tracker, cx| tracker.show_notice(text.map(Into::into), Vec::new(), cx));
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

    /// No remembered checkout is left: the welcome state, with nothing said (there was nothing to open).
    fn nothing_opened(&mut self, cx: &mut Context<Self>) {
        if let Some(operation) = self.opening.take() {
            self.operations.update(cx, |tracker, cx| tracker.complete(operation.id(), None, Vec::new(), cx));
        }
        self.open_cancelled(cx);
    }

    fn open_failed(&mut self, error: &anyhow::Error, cx: &mut Context<Self>) {
        self.set_opening(false, cx);
        let remembered = self.opening_remembered.take().map(|path| display(&path));
        if let Some(operation) = self.opening.take() {
            self.operations.update(cx, |tracker, cx| match remembered {
                None => tracker.fail_with(operation.id(), error, cx),
                Some(path) => {
                    let mut said = OperationError::from_error(error, Some(operation_text(&path).as_str()));
                    said.summary = format!("{} did not open: {}", Self::name(&path), said.summary);
                    said.details = format!("{path} did not open.\n\n{}", said.details);
                    tracker.fail(operation.id(), said, cx);
                }
            });
        }
        if self.session.is_none() {
            self.changes.update(cx, |changes, cx| changes.show_welcome_state(cx));
        }
        cx.emit(WorkspaceEvent::OpenFailed(format!("{error:#}")));
    }

    fn apply_opened(&mut self, read: OpenRead, cx: &mut Context<Self>) {
        let OpenRead { session, mut unstaged, mut staged, entries, scan, remember, busy } = read;
        let session = Rc::new(session);
        self.generation += 1;
        let previous = self.session.replace(session.clone());
        // (it was named by the list as it was when the opening began)
        self.follow_alias(cx);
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
        self.compare.update(cx, |compare, cx| compare.opened(Some(session.clone()), cx));
        self.find.update(cx, |find, cx| find.opened(Some(session.clone()), cx));
        let current = self.changes.read(cx).unstaged().clone();
        self.submodule_list.update(cx, |list, cx| list.apply(session.clone(), entries, current, cx));
        self.merge_inside(&session, &mut unstaged, &mut staged, cx);
        self.changes.update(cx, |changes, cx| {
            changes.set_visible(changes_view);
            changes.load(Some(session.clone()), unstaged, staged, changes_view, true, cx);
        });
        self.show_unread_notice(&session.status, cx);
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
        // After the lists: the stash row is not on the path to the first usable frame.
        self.stashes.update(cx, |stashes, cx| stashes.read(session.clone(), cx));
        if busy {
            self.busy.status = true;
            self.ask_again_later(cx);
        }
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
            // the person asked: a file that stays held is waited for again
            session.git.wait_for_held_files_again(&session.location);
            self.asked_anew += 1;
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
        let busy_reads = self.busy_reads.clone();
        let full_refresh = self.settings.read(cx).current().refresh_from_file_changes_off.clone();
        // A busy repository ends the refresh: the engine has waited, and the lists stay as the last one that succeeded
        // left them until the next one.
        let read = cx.background_spawn(crate::threading::guarded_read(async move {
            // What the read starts from: an unchanged signal and stamps later mean this status is still Git's answer.
            let sequence = watch.sequence();
            let before = watch.is_watching(&location).then(|| Baseline::read(&git, &location, sequence));
            let status = read_status(&git, &watch, &location, &full_refresh, &busy_reads)?;
            // Kept only when nothing moved during the read: a stamp that changed meanwhile leaves the next activation
            // to read again.
            let baseline = before.filter(|before| *before == Baseline::read(&git, &location, sequence));
            let (mut unstaged, mut staged) = ChangesWorkflow::build_lists(&status);
            super::FileItem::block_writes(&git, &location, &mut unstaged, &mut staged);
            let (entries, scan) = list_submodules(&git, &location, &status);
            anyhow::Ok((status, baseline, unstaged, staged, entries, scan))
        }));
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
                        let said = operation.and_then(|operation| {
                            this.operations.update(cx, |tracker, cx| {
                                if current && sgd_core::busy(&error).is_some() {
                                    // (it is read again: the row says so in short, Details has the whole reason)
                                    let text = tracker.get(operation.id()).map(|running| running.text().to_string());
                                    let mut said = OperationError::from_error(&error, text.as_deref());
                                    said.summary = BUSY_IN_SHORT.to_string();
                                    let details = said.details.clone();
                                    tracker.fail_quietly(operation.id(), said, cx);
                                    Some(details)
                                } else if current {
                                    tracker.fail_with(operation.id(), &error, cx);
                                    tracker.error().map(|error| error.details.clone())
                                } else {
                                    tracker.complete(operation.id(), None, Vec::new(), cx);
                                    None
                                }
                            })
                        });
                        if current {
                            this.busy.status = sgd_core::busy(&error).is_some();
                            if this.busy.status {
                                this.busy.said = said;
                                this.ask_again_later(cx);
                            } else {
                                this.busy = BusyState::default();
                            }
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
        self.busy.status = false;
        // (the other readings ask again if they still have to: until then the waits go on growing)
        let (asked, waited) = (self.busy.asked, std::mem::take(&mut self.busy.readers));
        self.settle_busy(cx);
        if waited {
            self.busy.asked = asked;
        }
        let changes_view = self.view == WorkspaceView::Changes;
        let current = self.changes.read(cx).unstaged().clone();
        self.submodule_list.update(cx, |list, cx| list.apply(next.clone(), entries, current, cx));
        self.merge_inside(&next, &mut unstaged, &mut staged, cx);
        self.changes
            .update(cx, |changes, cx| changes.load(Some(next.clone()), unstaged, staged, changes_view, false, cx));
        self.show_unread_notice(&next.status, cx);
        // F5 reads every submodule again; an automatic refresh reads only those that may have changed.
        self.submodule_scan.update(cx, |scanner, cx| scanner.scan(&next, !background, Some(scan), cx));
        let comparing = self.compare.read(cx).is_open();
        let finding = self.find.read(cx).is_open();
        self.history.update(cx, |history, cx| {
            history.set_session(Some(next.clone()), cx);
            if !changes_view && !comparing && !finding {
                history.enter(cx);
            }
        });
        self.compare.update(cx, |compare, cx| {
            if changes_view {
                compare.refreshed_while_hidden(next.clone(), !background);
            } else {
                compare.enter(next.clone(), !background, cx);
            }
        });
        self.find.update(cx, |find, cx| {
            if changes_view {
                find.refreshed_while_hidden(next.clone());
            } else {
                find.enter(next.clone(), !background, cx);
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
        if self.is_behind() {
            self.refresh(true, cx);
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
        // A check that panicked does not say "unchanged": the status is read again and the error is shown.
        let check = cx.background_spawn({
            let session = session.clone_parts();
            crate::threading::caught(async move {
                Baseline::read(&session.0, &session.1, baseline.sequence) == baseline
                    && watch.sequence() == baseline.sequence
            })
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
                match unchanged {
                    Ok(true) => this.refreshes_skipped += 1,
                    Ok(false) => this.refresh(true, cx),
                    Err(error) => {
                        this.refresh(true, cx);
                        this.operations.update(cx, |tracker, cx| {
                            tracker.report_error(error.operation_error(Some("Checking for changes")), cx)
                        });
                    }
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
        self.busy = BusyState::default();
        let Some(closed) = self.session.take() else { return };
        self.generation += 1;
        self.history.update(cx, |history, cx| {
            history.reset(cx);
            history.set_session(None, cx);
        });
        self.stashes.update(cx, |stashes, cx| stashes.opened(None, cx));
        self.compare.update(cx, |compare, cx| compare.opened(None, cx));
        self.find.update(cx, |find, cx| find.opened(None, cx));
        self.submodule_scan.update(cx, |scan, cx| scan.reset(None, cx));
        self.submodule_list.update(cx, |list, cx| list.reset(cx));
        self.watch.stop();
        self.baseline = None;
        self.release(Some(&closed), None, cx);
        self.changes.update(cx, |changes, cx| changes.close(cx));
        cx.notify();
    }

    pub fn set_view(&mut self, view: WorkspaceView, cx: &mut Context<Self>) {
        let comparing = self.compare.read(cx).is_open();
        self.switch_view(view, comparing, cx);
    }

    /// `comparing`: History is covered by "Compare branches", or is about to be.
    fn switch_view(&mut self, view: WorkspaceView, comparing: bool, cx: &mut Context<Self>) {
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
            let finding = self.find.read(cx).is_open();
            match (comparing, self.session.clone()) {
                (false, _) if finding => {}
                (false, _) => self.history.update(cx, |history, cx| history.enter(cx)),
                (true, Some(session)) => self.compare.update(cx, |compare, cx| compare.enter(session, false, cx)),
                (true, None) => {}
            }
            if finding && let Some(session) = self.session.clone() {
                self.find.update(cx, |find, cx| find.enter(session, false, cx));
            }
        } else {
            self.history.update(cx, |history, cx| history.leave(cx));
            self.compare.update(cx, |compare, cx| compare.leave(cx));
            self.find.update(cx, |find, cx| find.leave(cx));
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
                scan.unknown_inside_for(&session.location),
            );
        }
        super::FileItem::block_writes(&session.git, &session.location, unstaged, staged);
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
        // A status that was refused, or that left files out, does not say the checkout is clean.
        let head = self.session.as_ref().is_some_and(|session| {
            session.status.head.is_some() && session.status.refused.is_none() && session.status.unread.is_empty()
        });
        if clean && self.view == WorkspaceView::Changes && head && count == 0 {
            self.set_view(WorkspaceView::History, cx);
        }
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
        let closing = cx.background_spawn(crate::threading::caught(async move { git.close_repository(&location) }));
        cx.spawn(async move |this, cx| {
            if let Err(error) = closing.await {
                this.update(cx, |this, cx| {
                    this.operations.update(cx, |tracker, cx| {
                        tracker.report_error(error.operation_error(Some("Closing the repository")), cx)
                    })
                })
                .ok();
            }
        })
        .detach();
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

fn operation_text(path: &str) -> String {
    format!("Opening {}…", WorkspaceController::name(path))
}

impl WorkspaceSession {
    fn clone_parts(&self) -> (Git, RepositoryLocation) {
        (self.git.clone(), self.location.clone())
    }
}

/// How long an open waits before it reads a busy checkout once more.
const OPEN_BUSY_PAUSE: std::time::Duration = std::time::Duration::from_millis(300);

/// `first` when it is not a `Busy` failure; otherwise, after `pause` (and unless `cancelled`), one more `again`.
/// Another failure, or a second `Busy`, is returned as it is.
fn retry_when_busy<T>(
    first: anyhow::Result<T>,
    pause: std::time::Duration,
    cancelled: impl Fn() -> bool,
    again: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    match first {
        Err(error) if sgd_core::busy(&error).is_some() && !cancelled() => {
            std::thread::sleep(pause);
            if cancelled() { Err(error) } else { again() }
        }
        other => other,
    }
}

/// Why a status cannot vouch that a checkout has nothing to lose, or None when it can: it was refused, or it left files
/// out ("unread"). Anything that deletes or overwrites on the strength of "no changes" asks this first, because a file
/// the status could not read may be the one that would be lost.
pub fn unknown_state(status: &RepositoryStatus) -> Option<String> {
    unknown_reason(status).map(|reason| format!("{reason}. Check it with Git first."))
}

/// `unknown_state` without its advice: "its changes could not be read (...)" or "a.bin and 2 more files could not be read
/// (...), so it may hold changes".
pub fn unknown_reason(status: &RepositoryStatus) -> Option<String> {
    if let Some(refused) = &status.refused {
        return Some(format!("its changes could not be read ({refused})"));
    }
    let first = status.unread.first()?;
    let more = match status.unread.len() - 1 {
        0 => String::new(),
        1 => " and 1 more file".to_string(),
        n => format!(" and {n} more files"),
    };
    Some(format!("{}{more} could not be read ({}), so it may hold changes", first.path, first.reason))
}

/// What the Changes lists say in place of "No changes" when there is nothing to list and files were left out, or the
/// read has something to tell.
pub(crate) fn unread_empty(status: &RepositoryStatus) -> Option<String> {
    let notice = unread_notice(status)?;
    Some(match status.unread.len() {
        0 => format!("No changes in this checkout. {notice}"),
        _ => format!("{} {notice}", unread_short(status)?),
    })
}

/// [`unread_notice`] in a sentence that a narrow status row has room for; the whole one is in its tooltip and, with
/// nothing to list, in the Changes lists.
pub(crate) fn unread_short(status: &RepositoryStatus) -> Option<String> {
    let counted =
        |count: usize, one: &str, many: &str| if count == 1 { one.to_string() } else { format!("{count} {many}") };
    match (status.unread.len(), status.notes.len()) {
        (0, 0) => None,
        (0, notes) => Some(counted(notes, "A note about the changes.", "notes about the changes.")),
        (unread, _) => Some(format!("{} could not be read.", counted(unread, "1 file", "files"))),
    }
}

/// What the status row says about the status: the files it left out (D5, D2: the first one with its reason and how many
/// more), and where it answered differently from Git on purpose (`status.renames=copies`, a submodule ignore rule).
pub fn unread_notice(status: &RepositoryStatus) -> Option<String> {
    let note = status.notes.first().map(|note| match status.notes.len() - 1 {
        0 => note.clone(),
        more => format!("{note} (and {more} more notes)"),
    });
    let Some(first) = status.unread.first() else { return note };
    let more = match status.unread.len() - 1 {
        0 => String::new(),
        1 => " and 1 more file".to_string(),
        n => format!(" and {n} more files"),
    };
    let unread =
        format!("Changes to {}{more} are not listed: {}. Git shows them (git status).", first.path, first.reason);
    Some(match note {
        Some(note) => format!("{unread} {note}."),
        None => unread,
    })
}

#[cfg(test)]
mod open_retry_tests {
    use std::cell::Cell;
    use std::time::Duration;

    use super::retry_when_busy;

    fn busy() -> anyhow::Error {
        anyhow::Error::new(sgd_core::Busy {
            operation: "status".into(),
            reason: "the index changed while it was read".into(),
        })
    }

    #[test]
    fn a_busy_open_is_read_once_more() {
        let again = Cell::new(0);
        let read = retry_when_busy(
            Err(busy()),
            Duration::ZERO,
            || false,
            || {
                again.set(again.get() + 1);
                Ok(7)
            },
        );
        assert_eq!(read.unwrap(), 7);
        assert_eq!(again.get(), 1);
    }

    #[test]
    fn a_checkout_that_stays_busy_fails_as_busy_after_one_retry() {
        let again = Cell::new(0);
        let read: anyhow::Result<u8> = retry_when_busy(
            Err(busy()),
            Duration::ZERO,
            || false,
            || {
                again.set(again.get() + 1);
                Err(busy())
            },
        );
        let error = read.unwrap_err();
        assert!(sgd_core::busy(&error).is_some(), "{error:#}");
        assert!(format!("{error:#}").contains("Press F5 to read it again"), "{error:#}");
        assert_eq!(again.get(), 1, "one retry, not a loop");
    }

    #[test]
    fn other_results_and_a_cancelled_open_are_not_retried() {
        let never = || -> anyhow::Result<u8> { panic!("read again") };
        assert_eq!(retry_when_busy(Ok(1), Duration::ZERO, || false, never).unwrap(), 1);
        let other = retry_when_busy(Err(anyhow::anyhow!("not a repository")), Duration::ZERO, || false, never);
        assert_eq!(other.unwrap_err().to_string(), "not a repository");
        let cancelled = retry_when_busy(Err(busy()), Duration::ZERO, || true, never);
        assert!(sgd_core::busy(&cancelled.unwrap_err()).is_some());
    }
}

#[cfg(test)]
mod unknown_state_tests {
    use sgd_core::{RepositoryStatus, UnreadPath};

    use super::unknown_state;

    /// G2 recheck N4: a status that was refused or left files out must not read as "nothing here can be lost".
    #[test]
    fn a_status_that_was_refused_or_left_files_out_does_not_vouch_for_a_clean_checkout() {
        let clean = RepositoryStatus::default();
        assert_eq!(unknown_state(&clean), None);
        let refused = RepositoryStatus { refused: Some("a replace ref".into()), ..RepositoryStatus::default() };
        assert!(unknown_state(&refused).is_some_and(|text| text.contains("a replace ref")));
        let mut unread = RepositoryStatus::default();
        unread.unread.push(UnreadPath { path: "big.bin".into(), reason: "a filter converts it".into() });
        unread.unread.push(UnreadPath { path: "other.bin".into(), reason: "a filter converts it".into() });
        let text = unknown_state(&unread).expect("unread files are unknown state");
        assert!(text.contains("big.bin") && text.contains("and 1 more file") && text.contains("a filter"), "{text}");
        // The stash button's sentence: how many files could not be read, and why.
        let reason = super::unknown_reason(&unread).expect("unread files are unknown state");
        assert!(reason.starts_with("big.bin and 1 more file could not be read (a filter converts it)"), "{reason}");
        assert!(!reason.contains("Check it with Git"), "{reason}");
        // The Changes lists with nothing to list do not say "No changes" then.
        assert_eq!(super::unread_empty(&clean), None);
        assert_eq!(super::unread_short(&clean), None);
        assert_eq!(super::unread_short(&unread).as_deref(), Some("2 files could not be read."));
        let noted = RepositoryStatus { notes: vec!["Renames only".into()], ..RepositoryStatus::default() };
        assert_eq!(super::unread_short(&noted).as_deref(), Some("A note about the changes."));
        let empty = super::unread_empty(&noted).expect("a note is told where there is nothing to list");
        assert!(empty.starts_with("No changes in this checkout. Renames only"), "{empty}");
        let empty = super::unread_empty(&unread).expect("files could not be read");
        assert!(empty.starts_with("2 files could not be read. Changes to big.bin and 1 more file are not"), "{empty}");
    }
}
