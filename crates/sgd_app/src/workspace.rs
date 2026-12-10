//! The application shell: state, data flow and the window's root view. The views are in `title_bar.rs` and
//! `sidebar.rs` (more `impl Workspace`).
//!
//! Data flow (docs/ARCHITECTURE.md): every `sgd_core` call runs in `cx.background_spawn`; each kind of request keeps
//! its `Task` in a field, so a newer request drops the older one (the latest wins); results are applied on the UI
//! thread. F5 re-reads the status, worktrees, branches, stashes and the current History page and keeps the selections
//! whose items still exist.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use chrono::Utc;
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render, SharedString, Subscription, Task,
    UniformListScrollHandle, Window, actions, div, prelude::*, px,
};
use sgd_core::{
    BranchReference, Commit, Git, Identity, RepositoryLocation, RepositoryStatus, StashEntry, StreamPage, Worktree,
};

use crate::comparison::ComparisonPane;
use crate::items::{CommitRow, FileRow};
use crate::kit::UiBounds;
use crate::palette::Palette;
use crate::selector::{SelItem, Selector, SelectorEvent};
use crate::text_input::{TextInput, TextInputEvent};

actions!(sg_workspace, [Refresh, ShowChanges, ShowHistory, SelectNextRow, SelectPrevRow]);

pub fn bind_keys(cx: &mut gpui::App) {
    use gpui::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("f5", Refresh, Some("SgWorkspace")),
        KeyBinding::new("ctrl-r", Refresh, Some("SgWorkspace")),
        KeyBinding::new("ctrl-1", ShowChanges, Some("SgWorkspace")),
        KeyBinding::new("ctrl-2", ShowHistory, Some("SgWorkspace")),
        KeyBinding::new("cmd-1", ShowChanges, Some("SgWorkspace")),
        KeyBinding::new("cmd-2", ShowHistory, Some("SgWorkspace")),
        KeyBinding::new("down", SelectNextRow, Some("SgWorkspace")),
        KeyBinding::new("up", SelectPrevRow, Some("SgWorkspace")),
    ]);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Changes,
    History,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    Unstaged,
    Staged,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FlyoutKind {
    Repository,
    Worktree,
    Branch,
    Sync,
}

/// Timing events for the bench. `Workspace::render` decides that a frame shows something and schedules the event
/// with `defer_in`; GPUI on Windows draws and presents inside one app update and deferred work runs when it ends, so
/// the event arrives right after `Present` of that frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellEvent {
    /// The first frame with the repository open, the status applied, the title bar and the Changes (or History)
    /// list drawn.
    Usable,
    /// The first frame after a tab switch that shows the new tab.
    TabShown(Tab),
    /// The first frame that draws History commit rows after entering History or reading a page.
    HistoryRows,
    /// The first frame that draws the selected commit's file list.
    HistoryFiles,
    /// An F5 read finished and its result is applied. With `changed` it is sent after the first frame that shows
    /// the result; without it, as soon as the result was applied (nothing visible changed, so no frame is due).
    Refreshed { changed: bool },
    /// The first frame that draws a selection the user changed (a change, a commit or a commit's file).
    SelectionShown,
    /// The first frame after an F5 started (it shows the busy state).
    RefreshShown,
    /// Opening a repository failed (message).
    OpenFailed(String),
}

impl EventEmitter<ShellEvent> for Workspace {}

#[derive(Default)]
struct Milestones {
    usable: bool,
    tab_shown: Option<Tab>,
    history_rows: bool,
    history_files: bool,
    refreshed: bool,
    selection: bool,
    refresh_started: bool,
}

/// What an F5 still waits for; `changed` records whether any part brought something different.
#[derive(Default)]
struct RefreshTrack {
    changed: bool,
    status: bool,
    page: bool,
    files: bool,
    secondary: bool,
}

#[derive(Clone, Copy)]
enum RefreshPart {
    Page,
    Files,
    Secondary,
}

pub struct Flyout {
    pub kind: FlyoutKind,
    pub view: Entity<Selector>,
    _subscriptions: Vec<Subscription>,
}

pub struct Workspace {
    pub(crate) git: Option<Git>,
    /// The start-up read, until the first open takes it.
    startup: Option<sgd_core::StartupRead>,
    pub(crate) location: Option<RepositoryLocation>,
    pub(crate) status: RepositoryStatus,
    pub(crate) worktrees: Vec<Worktree>,
    pub(crate) branches: Vec<BranchReference>,
    pub(crate) stashes: Vec<StashEntry>,
    pub(crate) identity: Option<Identity>,
    pub(crate) loaded: bool,
    pub(crate) message: Option<SharedString>,
    pub(crate) error: Option<SharedString>,
    pub(crate) busy: Option<SharedString>,

    pub(crate) tab: Tab,
    pub(crate) unstaged: Rc<Vec<FileRow>>,
    pub(crate) staged: Rc<Vec<FileRow>>,
    pub(crate) selection: Option<(Section, String)>,

    pub(crate) commits: Rc<Vec<CommitRow>>,
    pub(crate) commit_view: Rc<Vec<usize>>,
    pub(crate) page: usize,
    pub(crate) has_next: bool,
    pub(crate) history_loaded: bool,
    pub(crate) history_busy: bool,
    pub(crate) selected_commit: Option<String>,
    pub(crate) commit_files: Rc<Vec<FileRow>>,
    pub(crate) file_view: Rc<Vec<usize>>,
    pub(crate) selected_file: Option<String>,
    pub(crate) files_busy: bool,
    pub(crate) search: Entity<TextInput>,
    pub(crate) file_filter: Entity<TextInput>,

    /// One pane per tab, like the C# window's `ChangesComparison` and `HistoryComparison`: each keeps its document
    /// while the other tab is shown, so switching back draws it in the same frame.
    pub(crate) changes_comparison: Option<Entity<ComparisonPane>>,
    pub(crate) history_comparison: Option<Entity<ComparisonPane>>,
    pub(crate) flyout: Option<Flyout>,
    pub(crate) sync_menu: bool,
    last_dismiss: Option<(FlyoutKind, Instant)>,

    pub(crate) unstaged_scroll: UniformListScrollHandle,
    pub(crate) staged_scroll: UniformListScrollHandle,
    pub(crate) commits_scroll: UniformListScrollHandle,
    pub(crate) files_scroll: UniformListScrollHandle,
    pub(crate) focus: FocusHandle,

    open_task: Task<()>,
    refresh_task: Task<()>,
    secondary_task: Task<()>,
    page_task: Task<()>,
    files_task: Task<()>,
    /// Starts the History helper after an open (C#: `WarmUp`); a newer open drops it.
    warm_up_task: Task<()>,
    secondary_busy: bool,
    refresh_track: Option<RefreshTrack>,
    milestones: Milestones,
    /// Events of the frame being rendered; the root's painted marker sends them after the frame is presented.
    frame_events: Rc<std::cell::RefCell<Vec<ShellEvent>>>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for Workspace {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

pub const PAGE_SIZE: usize = 200;

/// Everything the first read of a checkout returns.
struct Opened {
    git: Git,
    location: RepositoryLocation,
    status: RepositoryStatus,
}

impl Workspace {
    /// `startup`: the read `app::run` started for `repository` before the window (C#: `StartupRead`); the first open
    /// takes its result instead of reading again.
    pub fn new(
        repository: Option<PathBuf>,
        startup: Option<sgd_core::StartupRead>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| TextInput::new("Search commits by ID or message", cx));
        let file_filter = cx.new(|cx| TextInput::new("Filter changed files", cx));
        let subscriptions = vec![
            cx.subscribe(&search, |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => this.refilter_commits(cx),
                TextInputEvent::Cancel => {
                    this.search.update(cx, |input, cx| input.set_text("", cx));
                }
                TextInputEvent::Confirm => {}
            }),
            cx.subscribe(&file_filter, |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => this.refilter_files(cx),
                TextInputEvent::Cancel => {
                    this.file_filter.update(cx, |input, cx| input.set_text("", cx));
                }
                TextInputEvent::Confirm => {}
            }),
        ];
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.set_global(UiBounds::default());
        let mut this = Workspace {
            git: None,
            startup,
            location: None,
            status: RepositoryStatus::default(),
            worktrees: Vec::new(),
            branches: Vec::new(),
            stashes: Vec::new(),
            identity: None,
            loaded: false,
            message: None,
            error: None,
            busy: None,
            tab: Tab::Changes,
            unstaged: Rc::default(),
            staged: Rc::default(),
            selection: None,
            commits: Rc::default(),
            commit_view: Rc::default(),
            page: 0,
            has_next: false,
            history_loaded: false,
            history_busy: false,
            selected_commit: None,
            commit_files: Rc::default(),
            file_view: Rc::default(),
            selected_file: None,
            files_busy: false,
            search,
            file_filter,
            changes_comparison: None,
            history_comparison: None,
            flyout: None,
            sync_menu: false,
            last_dismiss: None,
            unstaged_scroll: UniformListScrollHandle::new(),
            staged_scroll: UniformListScrollHandle::new(),
            commits_scroll: UniformListScrollHandle::new(),
            files_scroll: UniformListScrollHandle::new(),
            focus,
            open_task: Task::ready(()),
            refresh_task: Task::ready(()),
            secondary_task: Task::ready(()),
            page_task: Task::ready(()),
            files_task: Task::ready(()),
            warm_up_task: Task::ready(()),
            secondary_busy: false,
            refresh_track: None,
            milestones: Milestones::default(),
            frame_events: Rc::default(),
            _subscriptions: subscriptions,
        };
        match repository {
            Some(path) => this.open(path, cx),
            None => this.message = Some("Open a repository: start the app with the checkout's path.".into()),
        }
        this
    }

    // ---------------------------------------------------------------------------------------------------------
    // Opening

    /// Opens (or switches to) the checkout at `path`: finds Git, reads the location and the status in the
    /// background, shows them, then reads the worktrees, branches, stashes and identity.
    pub fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.busy = Some("Reading changes…".into());
        self.error = None;
        self.message = None;
        let known_git = self.git.clone();
        let startup = self.startup.take();
        // The latest request wins: whatever the previous checkout still had in flight is dropped.
        self.refresh_task = Task::ready(());
        self.secondary_task = Task::ready(());
        self.page_task = Task::ready(());
        self.files_task = Task::ready(());
        self.refresh_track = None;
        self.open_task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    if let Some(result) = startup.and_then(|read| read.wait()) {
                        let read = result?;
                        return anyhow::Ok(Opened { git: read.git, location: read.location, status: read.status });
                    }
                    let git = match known_git {
                        Some(git) => git,
                        None => Git::find()?,
                    };
                    let location = git.open(&path)?;
                    let status = git.status(&location)?;
                    anyhow::Ok(Opened { git, location, status })
                })
                .await;
            sgd_workspace::latency::draw_main_soon();
            this.update(cx, |this, cx| match result {
                Ok(opened) => this.apply_opened(opened, cx),
                Err(error) => {
                    this.busy = None;
                    this.error = Some(format!("{error:#}").into());
                    this.message = Some("This folder could not be opened as a Git checkout.".into());
                    cx.emit(ShellEvent::OpenFailed(format!("{error:#}")));
                    cx.notify();
                }
            })
            .ok();
        });
        cx.notify();
    }

    fn apply_opened(&mut self, opened: Opened, cx: &mut Context<Self>) {
        let Opened { git, location, status } = opened;
        if self.changes_comparison.is_none() {
            let pane_git = git.clone();
            self.changes_comparison = Some(cx.new(|cx| ComparisonPane::new(pane_git, cx)));
            let pane_git = git.clone();
            self.history_comparison = Some(cx.new(|cx| ComparisonPane::new(pane_git, cx)));
        } else {
            // A different checkout: nothing of the old one stays on screen.
            self.clear_comparison(cx);
        }
        self.git = Some(git);
        self.location = Some(location.clone());
        // A different checkout: nothing carries over.
        self.worktrees.clear();
        self.branches.clear();
        self.stashes.clear();
        self.identity = None;
        self.commits = Rc::default();
        self.commit_view = Rc::default();
        self.commit_files = Rc::default();
        self.file_view = Rc::default();
        self.selected_commit = None;
        self.selected_file = None;
        self.history_loaded = false;
        self.page = 0;
        self.has_next = false;
        self.selection = None;
        self.busy = None;
        self.milestones.usable = true;
        let clean = status.changes.is_empty() && status.head.is_some();
        self.apply_status(status, true, cx);
        if clean {
            // A clean checkout opens in History (R32): the tip commit and its first file.
            self.tab = Tab::History;
        }
        if self.tab == Tab::History {
            self.read_page(0, false, cx);
        }
        self.read_secondary(cx);
        // C#: `WarmUp`: 1.5 s after a checkout opens, Core starts the History helper, so the first commit's file
        // list does not wait for a process start (which can take seconds on a machine with on-access scanning).
        let (git, location) = (self.git.clone(), self.location.clone());
        self.warm_up_task = cx.spawn(async move |_, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
            if let (Some(git), Some(location)) = (git, location) {
                cx.background_spawn(async move { git.warm_up(&location) }).await;
            }
        });
        cx.notify();
    }

    /// Worktrees, branches, stashes and the identity, each in its own background task; they fill their parts of the
    /// window as they arrive.
    fn read_secondary(&mut self, cx: &mut Context<Self>) {
        let (Some(git), Some(location)) = (self.git.clone(), self.location.clone()) else { return };
        let (g1, l1) = (git.clone(), location.clone());
        let worktrees = cx.background_spawn(async move { g1.worktrees(&l1) });
        let (g2, l2) = (git.clone(), location.clone());
        let branches = cx.background_spawn(async move { g2.branches(&l2) });
        let (g3, l3) = (git.clone(), location.clone());
        let stashes = cx.background_spawn(async move { g3.stashes(&l3) });
        let (g4, l4) = (git, location);
        let identity = cx.background_spawn(async move { g4.identity(&l4) });
        self.secondary_busy = true;
        self.secondary_task = cx.spawn(async move |this, cx| {
            let worktrees = worktrees.await;
            sgd_workspace::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                match worktrees {
                    Ok(list) => {
                        if list != this.worktrees {
                            this.note_changed();
                        }
                        this.worktrees = list;
                    }
                    Err(error) => this.note_error("worktrees", &error),
                }
                cx.notify();
            })
            .ok();
            let branches = branches.await;
            sgd_workspace::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                match branches {
                    Ok(list) => {
                        if list != this.branches {
                            this.note_changed();
                        }
                        this.branches = list;
                    }
                    Err(error) => this.note_error("branches", &error),
                }
                cx.notify();
            })
            .ok();
            let stashes = stashes.await;
            let identity = identity.await;
            sgd_workspace::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                match stashes {
                    Ok(list) => {
                        if list != this.stashes {
                            this.note_changed();
                        }
                        this.stashes = list;
                    }
                    Err(error) => this.note_error("stashes", &error),
                }
                match identity {
                    Ok(identity) => {
                        if identity != this.identity {
                            this.note_changed();
                        }
                        this.identity = identity;
                    }
                    Err(error) => this.note_error("identity", &error),
                }
                this.secondary_busy = false;
                this.refresh_done(RefreshPart::Secondary, false, cx);
                cx.notify();
            })
            .ok();
        });
    }

    fn note_error(&mut self, what: &str, error: &anyhow::Error) {
        log::warn!("reading {what} failed: {error:#}");
        self.error = Some(format!("Could not read {what}: {error:#}").into());
    }

    // ---------------------------------------------------------------------------------------------------------
    // Refresh (F5)

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let (Some(git), Some(location)) = (self.git.clone(), self.location.clone()) else { return };
        self.busy = Some("Refreshing…".into());
        self.refresh_track = Some(RefreshTrack { status: true, ..RefreshTrack::default() });
        self.milestones.refresh_started = true;
        let status = cx.background_spawn({
            let (git, location) = (git.clone(), location.clone());
            async move { git.status(&location) }
        });
        self.refresh_task = cx.spawn(async move |this, cx| {
            let status = status.await;
            sgd_workspace::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                match status {
                    Ok(status) => {
                        let changed = this.status != status;
                        this.apply_status(status, false, cx);
                        this.busy = None;
                        // Everything the refresh still waits for is registered before any read starts.
                        let history = this.history_loaded;
                        if let Some(track) = this.refresh_track.as_mut() {
                            track.status = false;
                            track.changed |= changed;
                            track.page = history;
                            // C#'s F5 raises `Refreshed` once the status is applied (and History re-entered); the stashes
                            // and the identity are read after it, so they are not part of the refresh.
                            track.secondary = false;
                        }
                        if history {
                            this.read_page(this.page, true, cx);
                        }
                        this.read_secondary(cx);
                        this.refresh_check(cx);
                    }
                    Err(error) => {
                        this.busy = None;
                        this.error = Some(format!("{error:#}").into());
                        this.refresh_track = None;
                        cx.emit(ShellEvent::Refreshed { changed: false });
                    }
                }
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    fn note_changed(&mut self) {
        if let Some(track) = self.refresh_track.as_mut() {
            track.changed = true;
        }
    }

    /// One part of an F5 finished (`changed`: it brought something different). When all parts are in, the
    /// `Refreshed` event goes out: after the next frame when something changed, at once when not.
    fn refresh_done(&mut self, part: RefreshPart, changed: bool, cx: &mut Context<Self>) {
        let Some(track) = self.refresh_track.as_mut() else { return };
        match part {
            RefreshPart::Page => track.page = false,
            RefreshPart::Files => track.files = false,
            RefreshPart::Secondary => track.secondary = false,
        }
        track.changed |= changed;
        self.refresh_check(cx);
    }

    /// Sends `Refreshed` when no part of the F5 is outstanding.
    fn refresh_check(&mut self, cx: &mut Context<Self>) {
        let Some(track) = self.refresh_track.as_ref() else { return };
        if track.status || track.page || track.files || track.secondary {
            return;
        }
        let changed = track.changed;
        self.refresh_track = None;
        if changed {
            self.milestones.refreshed = true;
            cx.notify();
        } else {
            cx.emit(ShellEvent::Refreshed { changed: false });
        }
    }

    // ---------------------------------------------------------------------------------------------------------
    // Changes

    fn apply_status(&mut self, status: RepositoryStatus, replaced: bool, cx: &mut Context<Self>) {
        if !replaced && self.loaded && self.status == status {
            // Unchanged (C#: `Changes.Load` keeps its lists): the lists and the selection stay, and the shown
            // comparison is only revalidated.
            self.show_selection(cx);
            return;
        }
        let unstaged: Vec<FileRow> =
            status.changes.iter().filter(|c| c.is_unstaged()).map(|c| FileRow::from_change(c, false)).collect();
        let staged: Vec<FileRow> = status
            .changes
            .iter()
            .filter(|c| c.is_staged() && !c.is_unmerged)
            .map(|c| FileRow::from_change(c, true))
            .collect();
        let first = unstaged
            .first()
            .map(|row| (Section::Unstaged, row.path.clone()))
            .or_else(|| staged.first().map(|row| (Section::Staged, row.path.clone())));
        let next = if replaced {
            first
        } else {
            match self.selection.clone() {
                Some((section, path)) => {
                    let (this_list, other_list) =
                        if section == Section::Unstaged { (&unstaged, &staged) } else { (&staged, &unstaged) };
                    let other = if section == Section::Unstaged { Section::Staged } else { Section::Unstaged };
                    if this_list.iter().any(|r| r.path == path) {
                        Some((section, path))
                    } else if other_list.iter().any(|r| r.path == path) {
                        Some((other, path))
                    } else {
                        first
                    }
                }
                // A selection the user cleared stays cleared; changes appearing in a clean checkout select the first.
                None => {
                    if self.unstaged.is_empty() && self.staged.is_empty() {
                        first
                    } else {
                        None
                    }
                }
            }
        };
        self.status = status;
        self.unstaged = Rc::new(unstaged);
        self.staged = Rc::new(staged);
        self.selection = next;
        self.loaded = true;
        self.show_selection(cx);
        cx.notify();
    }

    pub(crate) fn selected_row(&self) -> Option<&FileRow> {
        let (section, path) = self.selection.as_ref()?;
        let list = if *section == Section::Unstaged { &self.unstaged } else { &self.staged };
        list.iter().find(|row| row.path == *path)
    }

    /// Shows the selected change in the comparison, or its empty state.
    fn show_selection(&mut self, cx: &mut Context<Self>) {
        let (Some(pane), Some(location)) = (self.changes_comparison.clone(), self.location.clone()) else { return };
        let request = self.selected_row().and_then(|row| row.request(&location));
        pane.update(cx, |pane, cx| match request {
            Some(request) => pane.show(location, request, cx),
            None => pane.clear(cx),
        });
    }

    pub(crate) fn select_file(&mut self, section: Section, index: usize, cx: &mut Context<Self>) {
        let list = if section == Section::Unstaged { &self.unstaged } else { &self.staged };
        let Some(row) = list.get(index) else { return };
        let next = Some((section, row.path.clone()));
        if self.selection != next {
            self.selection = next;
            self.milestones.selection = true;
            self.show_selection(cx);
            cx.notify();
        }
    }

    fn move_change_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let total = self.unstaged.len() + self.staged.len();
        if total == 0 {
            return;
        }
        let current = self.selection.as_ref().and_then(|(section, path)| {
            let (list, base) =
                if *section == Section::Unstaged { (&self.unstaged, 0) } else { (&self.staged, self.unstaged.len()) };
            list.iter().position(|row| row.path == *path).map(|i| base + i)
        });
        let next = match current {
            Some(i) => (i as isize + delta).clamp(0, total as isize - 1) as usize,
            None => 0,
        };
        let (section, index) = if next < self.unstaged.len() {
            (Section::Unstaged, next)
        } else {
            (Section::Staged, next - self.unstaged.len())
        };
        self.select_file(section, index, cx);
        match section {
            Section::Unstaged => self.unstaged_scroll.scroll_to_item(index, gpui::ScrollStrategy::Nearest),
            Section::Staged => self.staged_scroll.scroll_to_item(index, gpui::ScrollStrategy::Nearest),
        }
    }

    // ---------------------------------------------------------------------------------------------------------
    // Tabs

    pub(crate) fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        self.milestones.tab_shown = Some(tab);
        // Each tab's pane keeps its document, so a switch shows the retained diff without a new request.
        if tab == Tab::History {
            if !self.history_loaded && !self.history_busy {
                self.read_page(0, false, cx);
            } else {
                // Rows and files that are already read are drawn with the tab.
                self.milestones.history_rows = !self.commit_view.is_empty();
                self.milestones.history_files = !self.file_view.is_empty();
            }
        }
        cx.notify();
    }

    // ---------------------------------------------------------------------------------------------------------
    // History

    fn tip(&self) -> Option<String> {
        self.status.head.clone()
    }

    /// Reads `page` of the history from the checked-out tip. `keep`: a refresh, which keeps the selected commit and
    /// file when they are still there.
    pub(crate) fn read_page(&mut self, page: usize, keep: bool, cx: &mut Context<Self>) {
        if !keep {
            // A page the user asked for supersedes the one a refresh was reading.
            self.refresh_done(RefreshPart::Page, false, cx);
        }
        let (Some(git), Some(location), Some(tip)) = (self.git.clone(), self.location.clone(), self.tip()) else {
            self.history_loaded = true;
            self.commits = Rc::default();
            self.commit_view = Rc::default();
            self.refresh_done(RefreshPart::Page, false, cx);
            cx.notify();
            return;
        };
        self.history_busy = true;
        self.page_task = cx.spawn(async move |this, cx| {
            let tip_for_read = tip.clone();
            let result =
                cx.background_spawn(async move { git.history_page(&location, &tip_for_read, page, PAGE_SIZE) }).await;
            sgd_workspace::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                this.history_busy = false;
                match result {
                    Ok(page) => this.apply_page(page, keep, cx),
                    Err(error) => {
                        this.error = Some(format!("Could not read the history: {error:#}").into());
                        this.history_loaded = true;
                        this.refresh_done(RefreshPart::Page, false, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    fn apply_page(&mut self, page: StreamPage<Commit>, keep: bool, cx: &mut Context<Self>) {
        let now = Utc::now();
        let rows: Vec<CommitRow> = page.items.into_iter().map(|commit| CommitRow::new(commit, now)).collect();
        let page_changed = keep
            && (self.page != page.number
                || self.commits.len() != rows.len()
                || self.commits.iter().zip(&rows).any(|(a, b)| a.commit.id != b.commit.id || a.relative != b.relative));
        self.page = page.number;
        self.has_next = page.has_next;
        self.commits = Rc::new(rows);
        self.history_loaded = true;
        // A refresh that reads the same page again shows no new rows; reading or entering a page does.
        self.milestones.history_rows = !keep && !self.commits.is_empty();
        self.refilter_commits(cx);
        let still_there =
            keep && self.selected_commit.as_ref().is_some_and(|id| self.commits.iter().any(|row| row.commit.id == *id));
        if !still_there {
            self.selected_commit = None;
            self.commit_files = Rc::default();
            self.file_view = Rc::default();
            self.selected_file = None;
            if let Some(first) = self.commits.first() {
                let id = first.commit.id.clone();
                self.select_commit_id(id, false, cx);
            } else {
                self.clear_comparison(cx);
            }
        } else if let Some(id) = self.selected_commit.clone() {
            self.select_commit_id(id, true, cx);
        }
        if keep {
            // The files of the (kept or new) selected commit are re-read too: the refresh waits for them.
            let files_follow = self.files_busy;
            if let Some(track) = self.refresh_track.as_mut() {
                track.files = files_follow;
            }
            self.refresh_done(RefreshPart::Page, page_changed, cx);
        }
    }

    fn clear_comparison(&mut self, cx: &mut Context<Self>) {
        if let Some(pane) = self.history_comparison.clone() {
            pane.update(cx, |pane, cx| pane.clear(cx));
        }
    }

    pub(crate) fn refilter_commits(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).text().trim().to_lowercase();
        let view: Vec<usize> = self
            .commits
            .iter()
            .enumerate()
            .filter(|(_, row)| query.is_empty() || row.search_key.contains(&query))
            .map(|(i, _)| i)
            .collect();
        self.commit_view = Rc::new(view);
        cx.notify();
    }

    pub(crate) fn refilter_files(&mut self, cx: &mut Context<Self>) {
        let query = self.file_filter.read(cx).text().trim().to_lowercase();
        let view: Vec<usize> = self
            .commit_files
            .iter()
            .enumerate()
            .filter(|(_, row)| query.is_empty() || row.path.to_lowercase().contains(&query))
            .map(|(i, _)| i)
            .collect();
        self.file_view = Rc::new(view);
        let shown = self.selected_file.as_ref().is_some_and(|path| {
            self.file_view.iter().any(|&i| self.commit_files.get(i).is_some_and(|row| row.path == *path))
        });
        if !shown && self.selected_file.is_some() {
            self.selected_file = None;
            self.clear_comparison(cx);
        }
        cx.notify();
    }

    pub(crate) fn select_commit_ix(&mut self, view_index: usize, cx: &mut Context<Self>) {
        let Some(&i) = self.commit_view.get(view_index) else { return };
        let id = self.commits[i].commit.id.clone();
        if self.selected_commit.as_deref() != Some(&id) {
            self.milestones.selection = true;
            self.select_commit_id(id, false, cx);
        }
    }

    /// Selects a commit and reads its files; the first file is selected (or, on a refresh, the one that was).
    fn select_commit_id(&mut self, id: String, keep_file: bool, cx: &mut Context<Self>) {
        let (Some(git), Some(location)) = (self.git.clone(), self.location.clone()) else { return };
        let parent =
            self.commits.iter().find(|row| row.commit.id == id).and_then(|row| row.commit.parents.first().cloned());
        self.selected_commit = Some(id.clone());
        if !keep_file {
            self.refresh_done(RefreshPart::Files, false, cx);
            self.selected_file = None;
            self.commit_files = Rc::default();
            self.file_view = Rc::default();
        }
        self.files_busy = true;
        cx.notify();
        self.files_task = cx.spawn(async move |this, cx| {
            let commit = id.clone();
            let result =
                cx.background_spawn(async move { git.commit_files(&location, &commit, parent.as_deref()) }).await;
            sgd_workspace::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                this.files_busy = false;
                if this.selected_commit.as_deref() != Some(&id) {
                    this.refresh_done(RefreshPart::Files, false, cx);
                    return;
                }
                let mut files_changed = false;
                match result {
                    Ok(files) => {
                        let rows: Vec<FileRow> = files.iter().map(FileRow::from_commit_file).collect();
                        files_changed = this.commit_files.len() != rows.len()
                            || this
                                .commit_files
                                .iter()
                                .zip(&rows)
                                .any(|(a, b)| a.path != b.path || a.letter != b.letter);
                        // Files that were read again by a refresh are not new to the frame.
                        this.milestones.history_files = !keep_file;
                        this.commit_files = Rc::new(rows);
                        this.refilter_files(cx);
                        let keep = keep_file
                            && this
                                .selected_file
                                .as_ref()
                                .is_some_and(|path| this.commit_files.iter().any(|r| r.path == *path));
                        if !keep {
                            this.selected_file =
                                this.file_view.first().and_then(|&i| this.commit_files.get(i)).map(|r| r.path.clone());
                        }
                        this.show_history_file(cx);
                    }
                    Err(error) => this.error = Some(format!("Could not read the commit's files: {error:#}").into()),
                }
                this.refresh_done(RefreshPart::Files, files_changed, cx);
                cx.notify();
            })
            .ok();
        });
    }

    pub(crate) fn select_commit_file(&mut self, view_index: usize, cx: &mut Context<Self>) {
        let Some(&i) = self.file_view.get(view_index) else { return };
        let path = self.commit_files[i].path.clone();
        if self.selected_file.as_ref() != Some(&path) {
            self.selected_file = Some(path);
            self.milestones.selection = true;
            self.show_history_file(cx);
            cx.notify();
        }
    }

    fn show_history_file(&mut self, cx: &mut Context<Self>) {
        let (Some(pane), Some(location)) = (self.history_comparison.clone(), self.location.clone()) else { return };
        let request = match (&self.selected_commit, &self.selected_file) {
            (Some(commit), Some(path)) => {
                let parent = self
                    .commits
                    .iter()
                    .find(|row| row.commit.id == *commit)
                    .and_then(|row| row.commit.parents.first().cloned());
                self.commit_files
                    .iter()
                    .find(|row| row.path == *path)
                    .map(|row| row.commit_request(&location, commit, parent.as_deref()))
            }
            _ => None,
        };
        pane.update(cx, |pane, cx| match request {
            Some(request) => pane.show(location, request, cx),
            None => pane.clear(cx),
        });
    }

    fn move_history_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.commit_view.is_empty() {
            return;
        }
        let current = self
            .selected_commit
            .as_ref()
            .and_then(|id| self.commit_view.iter().position(|&i| self.commits[i].commit.id == *id));
        let next = match current {
            Some(i) => (i as isize + delta).clamp(0, self.commit_view.len() as isize - 1) as usize,
            None => 0,
        };
        self.select_commit_ix(next, cx);
        self.commits_scroll.scroll_to_item(next, gpui::ScrollStrategy::Nearest);
    }

    pub(crate) fn newer_page(&mut self, cx: &mut Context<Self>) {
        if self.page > 0 && !self.history_busy {
            self.read_page(self.page - 1, false, cx);
        }
    }

    pub(crate) fn older_page(&mut self, cx: &mut Context<Self>) {
        if self.has_next && !self.history_busy {
            self.read_page(self.page + 1, false, cx);
        }
    }

    /// The first `ahead` commits of the newest page are not on the upstream branch yet.
    pub(crate) fn is_unpushed(&self, commit_index: usize) -> bool {
        self.page == 0 && commit_index < self.status.ahead as usize
    }

    // ---------------------------------------------------------------------------------------------------------
    // Flyouts

    pub(crate) fn toggle_flyout(&mut self, kind: FlyoutKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.flyout.as_ref().is_some_and(|f| f.kind == kind) {
            self.close_flyout(window, cx);
            return;
        }
        // The click that dismissed this very flyout (an outside press) must not reopen it.
        if let Some((last, at)) = self.last_dismiss
            && last == kind
            && at.elapsed().as_millis() < 200
        {
            return;
        }
        self.open_flyout(kind, window, cx);
    }

    fn open_flyout(&mut self, kind: FlyoutKind, window: &mut Window, cx: &mut Context<Self>) {
        let (placeholder, items, footer, empty, width) = self.flyout_content(kind);
        let view = cx.new(|cx| Selector::new(placeholder, items, footer, empty, width, window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&view, window, |this, _view, event: &SelectorEvent, window, cx| match event {
                SelectorEvent::Chosen(index) => this.flyout_chosen(*index, window, cx),
            }),
            cx.subscribe_in(&view, window, |this, _view, _: &gpui::DismissEvent, window, cx| {
                this.close_flyout(window, cx);
            }),
        ];
        self.flyout = Some(Flyout { kind, view, _subscriptions: subscriptions });
        cx.notify();
    }

    pub(crate) fn close_flyout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(flyout) = self.flyout.take() {
            self.last_dismiss = Some((flyout.kind, Instant::now()));
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn flyout_chosen(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let kind = self.flyout.as_ref().map(|f| f.kind);
        if kind == Some(FlyoutKind::Worktree)
            && let Some(worktree) = self.worktrees.get(index)
            && Some(&worktree.path) != self.location.as_ref().and_then(|l| l.worktree_path.as_ref())
        {
            let path = worktree.path.clone();
            self.close_flyout(window, cx);
            self.open(path, cx);
            return;
        }
        // Repository, branch and the sync menu are inert in this proof of concept.
        self.close_flyout(window, cx);
    }

    #[allow(clippy::type_complexity)]
    fn flyout_content(
        &self,
        kind: FlyoutKind,
    ) -> (&'static str, Vec<SelItem>, Vec<(&'static str, &'static str)>, &'static str, f32) {
        use crate::kit::ic;
        let current_worktree = self.location.as_ref().and_then(|l| l.worktree_path.clone());
        match kind {
            FlyoutKind::Worktree => {
                let items = self
                    .worktrees
                    .iter()
                    .map(|worktree| {
                        let mut tags = Vec::new();
                        if worktree.is_main {
                            tags.push("Main");
                        }
                        if worktree.is_locked {
                            tags.push("Locked");
                        }
                        let mut actions = vec![(ic::LOCK, "Lock this worktree")];
                        if !worktree.is_main {
                            actions.push((ic::MOVE, "Move this worktree"));
                            actions.push((ic::TRASH, "Remove this worktree"));
                        }
                        SelItem {
                            title: worktree.name().into(),
                            detail: Some(
                                worktree
                                    .branch
                                    .clone()
                                    .unwrap_or_else(|| {
                                        if worktree.is_detached { "detached HEAD".into() } else { String::new() }
                                    })
                                    .into(),
                            )
                            .filter(|d: &SharedString| !d.is_empty()),
                            subtitle: Some(worktree.path.display().to_string().into()),
                            tags,
                            current: current_worktree.as_ref() == Some(&worktree.path),
                            actions,
                        }
                    })
                    .collect();
                ("Find a worktree", items, vec![(ic::PLUS, "New worktree…")], "No worktree matches", 456.)
            }
            FlyoutKind::Branch => {
                let items = self
                    .branches
                    .iter()
                    .map(|branch| SelItem {
                        title: branch.name.clone().into(),
                        detail: branch
                            .worktree_path
                            .as_ref()
                            .filter(|p| Some(*p) != current_worktree.as_ref())
                            .and_then(|p| {
                                p.file_name().map(|n| SharedString::from(format!("in {}", n.to_string_lossy())))
                            }),
                        subtitle: None,
                        tags: Vec::new(),
                        current: self.status.branch.as_deref() == Some(branch.name.as_str()),
                        actions: Vec::new(),
                    })
                    .collect();
                ("Find a branch", items, vec![(ic::PLUS, "New branch…")], "No branch matches", 380.)
            }
            FlyoutKind::Repository => {
                let name = self.repository_name();
                let items = vec![SelItem {
                    title: name.into(),
                    detail: None,
                    subtitle: self.location.as_ref().map(|l| {
                        l.common_directory.parent().unwrap_or(&l.common_directory).display().to_string().into()
                    }),
                    tags: Vec::new(),
                    current: true,
                    actions: Vec::new(),
                }];
                ("Find a repository", items, vec![(ic::FOLDER_OPEN, "Open repository…")], "No repository matches", 456.)
            }
            FlyoutKind::Sync => ("", Vec::new(), Vec::new(), "", 0.),
        }
    }

    // ---------------------------------------------------------------------------------------------------------
    // Names

    /// The repository's name: the main worktree's folder name (the common directory's parent), as the C# title shows it.
    pub(crate) fn repository_name(&self) -> String {
        let Some(location) = &self.location else { return String::new() };
        let common = &location.common_directory;
        let folder =
            if common.file_name().is_some_and(|n| n == ".git") { common.parent() } else { Some(common.as_path()) };
        folder
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().trim_end_matches(".git").to_string())
            .unwrap_or_else(|| common.display().to_string())
    }

    pub(crate) fn worktree_name(&self) -> String {
        let Some(location) = &self.location else { return String::new() };
        match &location.worktree_path {
            Some(path) => {
                path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.display().to_string())
            }
            None => "(bare)".to_string(),
        }
    }

    pub(crate) fn branch_text(&self) -> String {
        match (&self.status.branch, &self.status.head) {
            (Some(branch), _) => branch.clone(),
            (None, Some(head)) => format!("detached at {}", &head[..head.len().min(8)]),
            (None, None) => "no commits yet".to_string(),
        }
    }

    pub(crate) fn path_text(&self) -> String {
        self.location
            .as_ref()
            .and_then(|l| l.worktree_path.clone().or_else(|| Some(l.git_directory.clone())))
            .map(|p| p.display().to_string().trim_start_matches(r"\\?\").to_string())
            .unwrap_or_default()
    }

    // ---------------------------------------------------------------------------------------------------------
    // Actions

    fn on_refresh(&mut self, _: &Refresh, _window: &mut Window, cx: &mut Context<Self>) {
        self.refresh(cx);
    }

    fn on_show_changes(&mut self, _: &ShowChanges, _window: &mut Window, cx: &mut Context<Self>) {
        self.set_tab(Tab::Changes, cx);
    }

    fn on_show_history(&mut self, _: &ShowHistory, _window: &mut Window, cx: &mut Context<Self>) {
        self.set_tab(Tab::History, cx);
    }

    fn on_next_row(&mut self, _: &SelectNextRow, _window: &mut Window, cx: &mut Context<Self>) {
        match self.tab {
            Tab::Changes => self.move_change_selection(1, cx),
            Tab::History => self.move_history_selection(1, cx),
        }
    }

    fn on_prev_row(&mut self, _: &SelectPrevRow, _window: &mut Window, cx: &mut Context<Self>) {
        match self.tab {
            Tab::Changes => self.move_change_selection(-1, cx),
            Tab::History => self.move_history_selection(-1, cx),
        }
    }

    /// Collects the events of the milestones whose content is in the frame being rendered. They are sent by
    /// `frame_marker`, which paints last: it defers them to the end of the app update, which on Windows is right
    /// after that frame's `Present`.
    fn collect_milestones(&mut self) {
        let mut events = Vec::new();
        if std::mem::take(&mut self.milestones.usable) {
            events.push(ShellEvent::Usable);
        }
        if let Some(tab) = self.milestones.tab_shown.take() {
            events.push(ShellEvent::TabShown(tab));
        }
        if self.tab == Tab::History {
            if std::mem::take(&mut self.milestones.history_rows) {
                events.push(ShellEvent::HistoryRows);
            }
            if std::mem::take(&mut self.milestones.history_files) {
                events.push(ShellEvent::HistoryFiles);
            }
        }
        if std::mem::take(&mut self.milestones.refreshed) {
            events.push(ShellEvent::Refreshed { changed: true });
        }
        if std::mem::take(&mut self.milestones.selection) {
            events.push(ShellEvent::SelectionShown);
        }
        if std::mem::take(&mut self.milestones.refresh_started) {
            events.push(ShellEvent::RefreshShown);
        }
        self.frame_events.borrow_mut().extend(events);
    }

    /// An invisible element painted after everything else: when events are waiting, the frame that draws them is
    /// being painted now.
    fn frame_marker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let events = self.frame_events.clone();
        let this = cx.weak_entity();
        gpui::canvas(
            |_, _, _| {},
            move |_, _, window, cx| {
                window.on_mouse_event(|_: &gpui::ScrollEvent, phase, window, _| {
                    if phase == gpui::DispatchPhase::Capture {
                        sgd_workspace::latency::draw_soon_paced(window);
                    }
                });
                crate::bench::frame_painted(window, cx);
                let due: Vec<ShellEvent> = std::mem::take(&mut *events.borrow_mut());
                if due.is_empty() {
                    return;
                }
                let this = this.clone();
                cx.defer(move |cx| {
                    this.update(cx, |_, cx| {
                        for event in due {
                            cx.emit(event);
                        }
                    })
                    .ok();
                });
            },
        )
        .absolute()
        .size_full()
    }

    // ---------------------------------------------------------------------------------------------------------
    // For the bench (read-only)

    /// The Changes tab's comparison pane (created once the repository is found).
    pub fn changes_comparison(&self) -> Option<&Entity<ComparisonPane>> {
        self.changes_comparison.as_ref()
    }

    /// The History tab's comparison pane.
    pub fn history_comparison(&self) -> Option<&Entity<ComparisonPane>> {
        self.history_comparison.as_ref()
    }

    pub fn current_tab(&self) -> Tab {
        self.tab
    }

    /// Paths of the unstaged rows in list order.
    pub fn unstaged_paths(&self) -> Vec<String> {
        self.unstaged.iter().map(|row| row.path.clone()).collect()
    }

    /// Paths of the staged rows in list order.
    pub fn staged_paths(&self) -> Vec<String> {
        self.staged.iter().map(|row| row.path.clone()).collect()
    }

    /// The commits of the History page as shown (the search filter applied), newest first.
    pub fn history_commits(&self) -> Vec<&Commit> {
        self.commit_view.iter().filter_map(|&i| self.commits.get(i)).map(|row| &row.commit).collect()
    }

    pub fn selected_commit_id(&self) -> Option<&str> {
        self.selected_commit.as_deref()
    }

    /// Paths of the selected commit's files as shown (the file filter applied).
    pub fn commit_file_paths(&self) -> Vec<String> {
        self.file_view.iter().filter_map(|&i| self.commit_files.get(i)).map(|row| row.path.clone()).collect()
    }

    /// Scrolls a list so its row `index` is drawn (C#: `ListBox.ScrollIntoView`); `list` is `unstaged`, `staged`,
    /// `commit` or `file`, as in the bounds ids.
    pub fn scroll_into_view(&mut self, list: &str, index: usize, cx: &mut Context<Self>) {
        let handle = match list {
            "unstaged" => &self.unstaged_scroll,
            "staged" => &self.staged_scroll,
            "commit" => &self.commits_scroll,
            _ => &self.files_scroll,
        };
        handle.scroll_to_item(index, gpui::ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Identity of the two Changes lists (the refresh bench's `listsKept`).
    pub fn lists_identity(&self) -> (usize, usize) {
        (Rc::as_ptr(&self.unstaged) as *const () as usize, Rc::as_ptr(&self.staged) as *const () as usize)
    }

    /// The Changes selection as section and path.
    pub fn selection_key(&self) -> Option<String> {
        self.selection.as_ref().map(|(section, path)| format!("{section:?}:{path}"))
    }

    /// No read of the shell is in flight (the comparison pane's own reads are not counted).
    pub fn is_idle(&self) -> bool {
        self.busy.is_none()
            && !self.history_busy
            && !self.files_busy
            && !self.secondary_busy
            && self.refresh_track.is_none()
    }

    /// Window bounds of the clickable things (see `kit::UiBounds`).
    pub fn bounds(&self, cx: &mut gpui::App) -> UiBounds {
        UiBounds::of(cx)
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        UiBounds::of(cx).clear();
        self.collect_milestones();
        let palette = *Palette::get(cx);
        div()
            .id("workspace")
            .key_context("SgWorkspace")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_refresh))
            .on_action(cx.listener(Self::on_show_changes))
            .on_action(cx.listener(Self::on_show_history))
            .on_action(cx.listener(Self::on_next_row))
            .on_action(cx.listener(Self::on_prev_row))
            .capture_any_mouse_down(|_, window, _| sgd_workspace::latency::draw_soon(window))
            .capture_any_mouse_up(|_, window, _| sgd_workspace::latency::draw_soon(window))
            .capture_key_down(|_, window, _| sgd_workspace::latency::draw_soon(window))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.panel_bg)
            .text_color(palette.text)
            .font_family(crate::assets::UI_FONT)
            .text_size(px(13.))
            .line_height(gpui::relative(1.25))
            .child(self.render_chrome(window, cx))
            .child(self.render_body(window, cx))
            .child(self.render_app_icon(&palette))
            .child(self.frame_marker(cx))
    }
}
