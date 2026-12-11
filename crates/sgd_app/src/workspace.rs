//! The window's root view. Port of `Desktop/Views/MainWindow.axaml(.cs)`: it hosts the shell's view models
//! (`sgd_workspace::shell::ShellViewModel` and the entities it owns) and only binds and draws. The views are in
//! `title_bar.rs` and `sidebar.rs` (more `impl Workspace`); the comparison column is `comparison::ComparisonPane`.
//!
//! Data flow (docs/ARCHITECTURE.md): the workflows read Git on workers and apply the results on the UI thread; this
//! view reads their state while it renders, so GPUI redraws the window when one of them notifies. The window keeps
//! only view state here: flyouts, scroll positions, focus and the bench's frame milestones. Keys go through the
//! command registry (`CommandRegistry::dispatch_keystroke`); up and down move the selection of the shown list.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, KeyDownEvent, Render, Subscription,
    UniformListScrollHandle, Window, actions, div, prelude::*, px,
};
use sgd_core::Commit;
use sgd_workspace::commands::{
    CommandHandler, CommandRegistry, history_commands, repository_commands, workspace_commands,
};
use sgd_workspace::shell::{ShellViewModel, StatusViewModel, TitleBarViewModel};
use sgd_workspace::workflow::{
    ChangeSection, ChangeSelection, ChangesWorkflow, HistoryEvent, HistoryWorkflow, WorkspaceController,
    WorkspaceEvent, WorkspaceView,
};

use crate::comparison::ComparisonPane;
use crate::dialogs::DialogHost;
use crate::kit::UiBounds;
use crate::palette::Palette;
use crate::selector::{SelItem, Selector, SelectorEvent};
use crate::text_input::{TextInput, TextInputEvent};

actions!(sg_workspace, [SelectNextRow, SelectPrevRow]);

/// Up and down move the selection of the shown list (the lists' own keys in C#). Every other shortcut is a command
/// (`sgd_workspace::commands`), dispatched by the root's key handler.
pub fn bind_keys(cx: &mut App) {
    use gpui::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("down", SelectNextRow, Some("SgWorkspace")),
        KeyBinding::new("up", SelectPrevRow, Some("SgWorkspace")),
    ]);
}

/// The sidebar's tab (C#: `WorkspaceView`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Changes,
    History,
}

impl From<WorkspaceView> for Tab {
    fn from(view: WorkspaceView) -> Tab {
        match view {
            WorkspaceView::Changes => Tab::Changes,
            WorkspaceView::History => Tab::History,
        }
    }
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
    /// The first frame after an F5 started.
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

pub struct Flyout {
    pub kind: FlyoutKind,
    pub view: Entity<Selector>,
    _subscriptions: Vec<Subscription>,
}

pub struct Workspace {
    pub(crate) shell: Entity<ShellViewModel>,
    pub(crate) controller: Entity<WorkspaceController>,
    pub(crate) changes: Entity<ChangesWorkflow>,
    pub(crate) history: Entity<HistoryWorkflow>,
    pub(crate) title: Entity<TitleBarViewModel>,
    pub(crate) status: Entity<StatusViewModel>,
    pub(crate) commands: Entity<CommandRegistry>,
    pub(crate) search: Entity<TextInput>,
    pub(crate) file_filter: Entity<TextInput>,

    /// One pane per tab, like the C# window's `ChangesComparison` and `HistoryComparison`: each keeps its document
    /// while the other tab is shown, so switching back draws it in the same frame.
    pub(crate) changes_comparison: Entity<ComparisonPane>,
    pub(crate) history_comparison: Entity<ComparisonPane>,
    pub(crate) flyout: Option<Flyout>,
    pub(crate) sync_menu: bool,
    last_dismiss: Option<(FlyoutKind, Instant)>,

    pub(crate) unstaged_scroll: UniformListScrollHandle,
    pub(crate) staged_scroll: UniformListScrollHandle,
    pub(crate) commits_scroll: UniformListScrollHandle,
    pub(crate) files_scroll: UniformListScrollHandle,
    pub(crate) focus: FocusHandle,
    /// The dialog over the window (nothing drawn while no dialog is open).
    pub(crate) dialog_host: Entity<DialogHost>,

    /// An F5 runs (between `RefreshStarted` and `Refreshed`).
    refresh_pending: bool,
    /// The last open failed (the comparison column says so; the error is in the status row).
    pub(crate) open_failed: bool,
    milestones: Milestones,
    /// Events of the frame being rendered; the root's painted marker sends them after the frame is presented.
    frame_events: Rc<std::cell::RefCell<Vec<ShellEvent>>>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for Workspace {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Workspace {
    /// The window over `shell`; opens `repository` (C#: `ShellViewModel.Start`).
    pub fn new(
        shell: Entity<ShellViewModel>,
        repository: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (controller, title, status, commands) = {
            let shell = shell.read(cx);
            (shell.workspace().clone(), shell.title().clone(), shell.status().clone(), shell.commands().clone())
        };
        let (changes, history) = {
            let controller = controller.read(cx);
            (controller.changes().clone(), controller.history().clone())
        };
        let changes_workflow = changes.read(cx).comparison().clone();
        let history_workflow = history.read(cx).comparison().clone();
        let changes_comparison = cx.new(|cx| ComparisonPane::new(changes_workflow, cx));
        let history_comparison = cx.new(|cx| ComparisonPane::new(history_workflow, cx));
        let search = cx.new(|cx| TextInput::new("Search commits by ID or message", cx));
        let file_filter = cx.new(|cx| TextInput::new("Filter changed files", cx));
        let subscriptions = vec![
            cx.subscribe(&controller, |this, _, event: &WorkspaceEvent, cx| this.on_workspace_event(event, cx)),
            cx.subscribe(&history, |this, _, event: &HistoryEvent, cx| match event {
                HistoryEvent::CommitsApplied | HistoryEvent::SearchResultsApplied => {
                    this.milestones.history_rows = true;
                    cx.notify();
                }
                HistoryEvent::FilesApplied => {
                    this.milestones.history_files = true;
                    cx.notify();
                }
                HistoryEvent::UnpushedApplied
                | HistoryEvent::PagingChanged
                | HistoryEvent::MissingApplied
                | HistoryEvent::BranchesApplied => {}
            }),
            cx.subscribe(&search, |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    let text = input.read(cx).text().to_string();
                    this.history.update(cx, |history, cx| history.set_search_text(&text, cx));
                }
                TextInputEvent::Confirm => {
                    let text = input.read(cx).text().to_string();
                    this.history.update(cx, |history, cx| {
                        history.set_search_text(&text, cx);
                        history.search(cx);
                    });
                }
                TextInputEvent::Cancel => {
                    input.update(cx, |input, cx| input.set_text("", cx));
                    this.history.update(cx, |history, cx| history.clear_search(cx));
                }
            }),
            cx.subscribe(&file_filter, |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    let text = input.read(cx).text().to_string();
                    this.history.update(cx, |history, cx| history.set_file_filter(&text, cx));
                }
                TextInputEvent::Cancel => input.update(cx, |input, cx| input.set_text("", cx)),
                TextInputEvent::Confirm => {}
            }),
            // The search box follows the workflow when it clears the search itself (Esc, Clear search, a new
            // checkout).
            cx.observe(&history, |this, history, cx| {
                if history.read(cx).search_text().is_empty() && !this.search.read(cx).is_empty() {
                    this.search.update(cx, |input, cx| input.set_text("", cx));
                }
            }),
        ];
        // C#: `MainWindow.OnActivated`/`OnDeactivated` (the activation refresh).
        let activation = {
            let shell = shell.clone();
            cx.observe_window_activation(window, move |_, window, cx| {
                let active = window.is_window_active();
                shell.update(cx, |shell, cx| {
                    if active {
                        shell.window_activated(cx);
                    } else {
                        shell.window_deactivated();
                    }
                });
            })
        };
        let mut subscriptions = subscriptions;
        subscriptions.push(activation);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.set_global(crate::dialogs::DialogCommands(commands.clone()));
        let dialog_host = {
            let service = shell.read(cx).dialogs().clone();
            cx.new(|cx| DialogHost::new(service, window, cx))
        };
        cx.set_global(UiBounds::default());
        let this = Workspace {
            shell: shell.clone(),
            controller,
            changes,
            history,
            title,
            status,
            commands,
            search,
            file_filter,
            changes_comparison,
            history_comparison,
            flyout: None,
            sync_menu: false,
            last_dismiss: None,
            unstaged_scroll: UniformListScrollHandle::new(),
            staged_scroll: UniformListScrollHandle::new(),
            commits_scroll: UniformListScrollHandle::new(),
            files_scroll: UniformListScrollHandle::new(),
            focus,
            dialog_host,
            refresh_pending: false,
            open_failed: false,
            milestones: Milestones::default(),
            frame_events: Rc::default(),
            _subscriptions: subscriptions,
        };
        this.attach_view_commands(cx);
        shell.update(cx, |shell, cx| shell.start(repository.as_deref(), cx));
        this
    }

    fn on_workspace_event(&mut self, event: &WorkspaceEvent, cx: &mut Context<Self>) {
        match event {
            WorkspaceEvent::Opened => {
                self.open_failed = false;
                self.milestones.usable = true;
                cx.notify();
            }
            WorkspaceEvent::OpenFailed(message) => {
                self.open_failed = true;
                cx.emit(ShellEvent::OpenFailed(message.clone()));
                cx.notify();
            }
            WorkspaceEvent::RefreshStarted { background } => {
                if !background {
                    self.refresh_pending = true;
                    self.milestones.refresh_started = true;
                    cx.notify();
                }
            }
            WorkspaceEvent::Refreshed { changed } => {
                if !std::mem::take(&mut self.refresh_pending) {
                    return;
                }
                if *changed {
                    self.milestones.refreshed = true;
                    cx.notify();
                } else {
                    cx.emit(ShellEvent::Refreshed { changed: false });
                }
            }
            WorkspaceEvent::ViewChanged(view) => {
                let tab = Tab::from(*view);
                self.milestones.tab_shown = Some(tab);
                if tab == Tab::History {
                    // Rows and files that are already read are drawn with the tab.
                    let history = self.history.read(cx);
                    self.milestones.history_rows = !history.commits().is_empty();
                    self.milestones.history_files = !history.visible_files().is_empty();
                }
                cx.notify();
            }
        }
    }

    /// The commands whose work is the window's own (C#: the window's handlers): panes, the comparison's changes,
    /// the search box and the selectors.
    fn attach_view_commands(&self, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let view = |f: fn(&mut Workspace, &mut Window, &mut Context<Workspace>)| {
            let this = this.clone();
            CommandHandler::new(move |window, cx| {
                this.update(cx, |workspace, cx| f(workspace, window, cx)).ok();
            })
        };
        let handlers = [
            (workspace_commands::NEXT_PANE, view(|this, window, cx| this.move_pane_focus(window, cx))),
            (workspace_commands::PREVIOUS_PANE, view(|this, window, cx| this.move_pane_focus(window, cx))),
            (
                history_commands::NEXT_CHANGE,
                view(|this, _, cx| this.active_pane(cx).update(cx, |pane, cx| pane.next_change(cx))),
            ),
            (
                history_commands::PREVIOUS_CHANGE,
                view(|this, _, cx| this.active_pane(cx).update(cx, |pane, cx| pane.previous_change(cx))),
            ),
            (history_commands::SEARCH, view(|this, window, cx| this.focus_search(window, cx))),
            (
                repository_commands::SHOW_REPOSITORIES,
                view(|this, window, cx| this.toggle_flyout(FlyoutKind::Repository, window, cx)),
            ),
            (
                repository_commands::SHOW_WORKTREES,
                view(|this, window, cx| this.toggle_flyout(FlyoutKind::Worktree, window, cx)),
            ),
            (
                repository_commands::SHOW_BRANCHES,
                view(|this, window, cx| this.toggle_flyout(FlyoutKind::Branch, window, cx)),
            ),
            (
                repository_commands::SHOW_SYNC_MENU,
                view(|this, _, cx| {
                    this.sync_menu = !this.sync_menu;
                    cx.notify();
                }),
            ),
        ];
        self.commands.update(cx, |commands, cx| {
            for (id, handler) in handlers {
                commands.set_handler(id, handler, cx);
            }
        });
    }

    pub(crate) fn view(&self, cx: &App) -> WorkspaceView {
        self.controller.read(cx).view()
    }

    pub(crate) fn tab(&self, cx: &App) -> Tab {
        Tab::from(self.view(cx))
    }

    fn active_pane(&self, cx: &App) -> Entity<ComparisonPane> {
        match self.view(cx) {
            WorkspaceView::Changes => self.changes_comparison.clone(),
            WorkspaceView::History => self.history_comparison.clone(),
        }
    }

    /// F6 and Shift+F6: between the lists and the comparison.
    fn move_pane_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.active_pane(cx);
        if pane.read(cx).focus_handle(cx).contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        } else {
            let handle = pane.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    /// Primary+F: History's search box.
    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.controller.update(cx, |controller, cx| controller.set_view(WorkspaceView::History, cx));
        let handle = self.search.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    pub(crate) fn run_command(&self, id: &str, window: &mut Window, cx: &mut App) {
        CommandRegistry::execute(&self.commands, id, window, cx);
    }

    // ---------------------------------------------------------------------------------------------------------
    // Selections (the lists' clicks and keys)

    pub(crate) fn select_file(&mut self, section: ChangeSection, index: usize, cx: &mut Context<Self>) {
        let changes = self.changes.read(cx);
        let Some(item) = changes.list_of(section).get(index).cloned() else { return };
        if changes.selected().is_some_and(|selected| Arc::ptr_eq(selected, &item)) && changes.selection().count() == 1 {
            return;
        }
        self.milestones.selection = true;
        self.changes.update(cx, |changes, cx| changes.set_selection(ChangeSelection::single(Some(&item)), cx));
    }

    fn move_change_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let changes = self.changes.read(cx);
        let (unstaged, staged) = (changes.unstaged().clone(), changes.staged().clone());
        let total = unstaged.len() + staged.len();
        if total == 0 {
            return;
        }
        let current = changes.selected().and_then(|selected| match changes.selection().section() {
            ChangeSection::Unstaged => unstaged.iter().position(|item| Arc::ptr_eq(item, selected)),
            ChangeSection::Staged => {
                staged.iter().position(|item| Arc::ptr_eq(item, selected)).map(|i| unstaged.len() + i)
            }
        });
        let next = match current {
            Some(i) => (i as isize + delta).clamp(0, total as isize - 1) as usize,
            None => 0,
        };
        let (section, index) = if next < unstaged.len() {
            (ChangeSection::Unstaged, next)
        } else {
            (ChangeSection::Staged, next - unstaged.len())
        };
        self.select_file(section, index, cx);
        match section {
            ChangeSection::Unstaged => self.unstaged_scroll.scroll_to_item(index, gpui::ScrollStrategy::Nearest),
            ChangeSection::Staged => self.staged_scroll.scroll_to_item(index, gpui::ScrollStrategy::Nearest),
        }
    }

    pub(crate) fn select_commit_ix(&mut self, index: usize, cx: &mut Context<Self>) {
        let history = self.history.read(cx);
        let Some(item) = history.commits().get(index).cloned() else { return };
        if history.selected_commit().is_some_and(|selected| Arc::ptr_eq(selected, &item))
            && history.selection_count() == 1
        {
            return;
        }
        self.milestones.selection = true;
        self.history.update(cx, |history, cx| history.set_selection(vec![item.clone()], Some(item), cx));
    }

    pub(crate) fn select_commit_file(&mut self, index: usize, cx: &mut Context<Self>) {
        let history = self.history.read(cx);
        let Some(file) = history.visible_files().get(index).cloned() else { return };
        if history.selected_file().is_some_and(|selected| Arc::ptr_eq(selected, &file)) {
            return;
        }
        self.milestones.selection = true;
        self.history.update(cx, |history, cx| history.select_file(Some(file), cx));
    }

    fn move_history_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let history = self.history.read(cx);
        let commits = history.commits().clone();
        if commits.is_empty() {
            return;
        }
        let current =
            history.selected_commit().and_then(|selected| commits.iter().position(|item| Arc::ptr_eq(item, selected)));
        let next = match current {
            Some(i) => (i as isize + delta).clamp(0, commits.len() as isize - 1) as usize,
            None => 0,
        };
        self.select_commit_ix(next, cx);
        self.commits_scroll.scroll_to_item(next, gpui::ScrollStrategy::Nearest);
    }

    pub(crate) fn set_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        let id = match tab {
            Tab::Changes => workspace_commands::SHOW_CHANGES,
            Tab::History => workspace_commands::SHOW_HISTORY,
        };
        self.run_command(id, window, cx);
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
        let (placeholder, items, footer, empty, width) = self.flyout_content(kind, cx);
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
        if kind == Some(FlyoutKind::Worktree) {
            let current = self.controller.read(cx).session().and_then(|session| session.location.worktree_path.clone());
            let chosen = self.title.read(cx).worktrees().get(index).map(|worktree| worktree.path.clone());
            if let Some(path) = chosen
                && Some(&path) != current.as_ref()
            {
                self.close_flyout(window, cx);
                self.controller.update(cx, |controller, cx| controller.open(&path, cx));
                return;
            }
        }
        // Repository, branch and the sync menu wait for the header actions (`HeaderActions`).
        self.close_flyout(window, cx);
    }

    #[allow(clippy::type_complexity)]
    fn flyout_content(
        &self,
        kind: FlyoutKind,
        cx: &App,
    ) -> (&'static str, Vec<SelItem>, Vec<(&'static str, &'static str)>, &'static str, f32) {
        use crate::kit::ic;
        let session = self.controller.read(cx).session().cloned();
        let current_worktree = session.as_ref().and_then(|session| session.location.worktree_path.clone());
        let title = self.title.read(cx);
        match kind {
            FlyoutKind::Worktree => {
                let items = title
                    .worktrees()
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
                            .filter(|d: &gpui::SharedString| !d.is_empty()),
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
                let branch = session.as_ref().and_then(|session| session.status.branch.clone());
                let items = title
                    .branches()
                    .iter()
                    .map(|reference| SelItem {
                        title: reference.name.clone().into(),
                        detail: reference
                            .worktree_path
                            .as_ref()
                            .filter(|p| Some(*p) != current_worktree.as_ref())
                            .and_then(|p| {
                                p.file_name().map(|n| gpui::SharedString::from(format!("in {}", n.to_string_lossy())))
                            }),
                        subtitle: None,
                        tags: Vec::new(),
                        current: branch.as_deref() == Some(reference.name.as_str()),
                        actions: Vec::new(),
                    })
                    .collect();
                ("Find a branch", items, vec![(ic::PLUS, "New branch…")], "No branch matches", 380.)
            }
            FlyoutKind::Repository => {
                let items = session
                    .iter()
                    .map(|session| SelItem {
                        title: session.repository_name.clone().into(),
                        detail: None,
                        subtitle: Some(session.main_path.clone().into()),
                        tags: Vec::new(),
                        current: true,
                        actions: Vec::new(),
                    })
                    .collect();
                ("Find a repository", items, vec![(ic::FOLDER_OPEN, "Open repository…")], "No repository matches", 456.)
            }
            FlyoutKind::Sync => ("", Vec::new(), Vec::new(), "", 0.),
        }
    }

    // ---------------------------------------------------------------------------------------------------------
    // Keys

    /// A dialog is open: the lists and shortcuts behind it are out of reach (C#: `KeyboardShortcuts` is suspended).
    fn dialog_open(&self, cx: &App) -> bool {
        self.shell.read(cx).dialogs().read(cx).is_open()
    }

    fn on_next_row(&mut self, _: &SelectNextRow, _window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open(cx) {
            return;
        }
        match self.tab(cx) {
            Tab::Changes => self.move_change_selection(1, cx),
            Tab::History => self.move_history_selection(1, cx),
        }
    }

    fn on_prev_row(&mut self, _: &SelectPrevRow, _window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open(cx) {
            return;
        }
        match self.tab(cx) {
            Tab::Changes => self.move_change_selection(-1, cx),
            Tab::History => self.move_history_selection(-1, cx),
        }
    }

    /// Unhandled keys reach the command registry (C#: `KeyboardShortcuts`).
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open(cx) {
            return;
        }
        let commands = self.commands.clone();
        if CommandRegistry::dispatch_keystroke(&commands, &event.keystroke, window, cx) {
            cx.stop_propagation();
        }
    }

    // ---------------------------------------------------------------------------------------------------------
    // Frame milestones (the bench)

    /// Collects the events of the milestones whose content is in the frame being rendered. They are sent by
    /// `frame_marker`, which paints last: it defers them to the end of the app update, which on Windows is right
    /// after that frame's `Present`.
    fn collect_milestones(&mut self, cx: &App) {
        let mut events = Vec::new();
        if std::mem::take(&mut self.milestones.usable) {
            events.push(ShellEvent::Usable);
        }
        if let Some(tab) = self.milestones.tab_shown.take() {
            events.push(ShellEvent::TabShown(tab));
        }
        if self.tab(cx) == Tab::History {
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

    /// The Changes tab's comparison pane.
    pub fn changes_comparison(&self) -> Option<&Entity<ComparisonPane>> {
        Some(&self.changes_comparison)
    }

    /// The History tab's comparison pane.
    pub fn history_comparison(&self) -> Option<&Entity<ComparisonPane>> {
        Some(&self.history_comparison)
    }

    pub fn current_tab(&self, cx: &App) -> Tab {
        self.tab(cx)
    }

    /// Paths of the unstaged rows in list order.
    pub fn unstaged_paths(&self, cx: &App) -> Vec<String> {
        self.changes.read(cx).unstaged().iter().map(|item| item.path.clone()).collect()
    }

    /// Paths of the staged rows in list order.
    pub fn staged_paths(&self, cx: &App) -> Vec<String> {
        self.changes.read(cx).staged().iter().map(|item| item.path.clone()).collect()
    }

    /// The commits of the History page as shown, newest first.
    pub fn history_commits(&self, cx: &App) -> Vec<Commit> {
        self.history.read(cx).commits().iter().map(|item| item.commit.clone()).collect()
    }

    pub fn selected_commit_id(&self, cx: &App) -> Option<String> {
        self.history.read(cx).selected_commit().map(|item| item.commit.id.clone())
    }

    /// Paths of the selected commit's files as shown (the file filter applied).
    pub fn commit_file_paths(&self, cx: &App) -> Vec<String> {
        self.history.read(cx).visible_files().iter().map(|item| item.path.clone()).collect()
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
    pub fn lists_identity(&self, cx: &App) -> (usize, usize) {
        let changes = self.changes.read(cx);
        (Arc::as_ptr(changes.unstaged()) as *const () as usize, Arc::as_ptr(changes.staged()) as *const () as usize)
    }

    /// The Changes selection as section and path.
    pub fn selection_key(&self, cx: &App) -> Option<String> {
        let changes = self.changes.read(cx);
        let section = changes.selection().section();
        changes.selected().map(|item| format!("{section:?}:{}", item.path))
    }

    /// No read of the shell is in flight (the comparison panes' own reads are not counted).
    pub fn is_idle(&self, cx: &App) -> bool {
        !self.controller.read(cx).is_opening()
            && !self.refresh_pending
            && self.history.read(cx).is_idle()
            && !self.title.read(cx).is_reading()
    }

    /// Window bounds of the clickable things (see `kit::UiBounds`).
    pub fn bounds(&self, cx: &mut App) -> UiBounds {
        UiBounds::of(cx)
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        UiBounds::of(cx).clear();
        self.collect_milestones(cx);
        let palette = *Palette::get(cx);
        div()
            .id("workspace")
            .key_context("SgWorkspace")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_next_row))
            .on_action(cx.listener(Self::on_prev_row))
            .on_key_down(cx.listener(Self::on_key_down))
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
            .child(self.dialog_host.clone())
            .child(self.frame_marker(cx))
    }
}
