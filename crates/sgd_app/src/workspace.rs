//! The window's root view. Port of `Desktop/Views/MainWindow.axaml(.cs)`: it hosts the shell's view models
//! (`sgd_workspace::shell::ShellViewModel` and the entities it owns) and composes the areas in `views` (docs/RUST.md,
//! "Views"): the title bar and the status row, the sidebar's tab strip over the Changes or History tab, the seam,
//! the comparison column (`comparison::ComparisonPane`, one per tab) and the dialog host over everything.
//!
//! Only the composition lives here: the layout, the tabs' switch, the dialog host, the keys that are the window's
//! (Up and Down for the shown list, every shortcut through the command registry, F6 between the panes) and the bench's
//! hooks (frame milestones, read-only accessors). Each area's drawing and view state is in its own module.
//!
//! Data flow (docs/ARCHITECTURE.md): the workflows read Git on workers and apply the results on the UI thread; the
//! areas read their state while they render, so GPUI draws an area again when one of them notifies.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, KeyDownEvent, Render, Subscription,
    Window, actions, div, prelude::*, px,
};
use sgd_core::Commit;
use sgd_workspace::commands::{
    CommandHandler, CommandRegistry, history_commands, repository_commands, workspace_commands,
};
use sgd_workspace::shell::{ShellViewModel, TitleBarViewModel};
use sgd_workspace::workflow::{
    ChangeSection, ChangesWorkflow, HistoryEvent, HistoryWorkflow, WorkspaceController, WorkspaceEvent, WorkspaceView,
};

use crate::comparison::ComparisonPane;
use crate::dialogs::DialogHost;
use crate::kit::UiBounds;
use crate::palette::Palette;
use crate::views::changes::ChangesTab;
use crate::views::cherry_pick_banner::CherryPickBannerView;
use crate::views::history::{HistoryList, HistoryTab};
use crate::views::sidebar::SidebarTabs;
use crate::views::status_bar::StatusBar;
use crate::views::submodules::detail::SubmoduleDetailView;
use crate::views::title_bar::TitleBar;
use crate::views::{SelectionShown, area, splitter, welcome};

pub use crate::views::sidebar::Tab;
pub use crate::views::title_bar::FlyoutKind;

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
    refresh_started: bool,
}

pub struct Workspace {
    shell: Entity<ShellViewModel>,
    controller: Entity<WorkspaceController>,
    changes: Entity<ChangesWorkflow>,
    history: Entity<HistoryWorkflow>,
    title: Entity<TitleBarViewModel>,
    commands: Entity<CommandRegistry>,

    title_bar: Entity<TitleBar>,
    status_bar: Entity<StatusBar>,
    changes_tab: Entity<ChangesTab>,
    history_tab: Entity<HistoryTab>,
    cherry_pick_banner: Entity<CherryPickBannerView>,
    /// A submodule's commits in place of the comparison (C#: `MainWindow`'s `SubmoduleDetail`).
    submodule_detail: Entity<SubmoduleDetailView>,
    /// One pane per tab, like the C# window's `ChangesComparison` and `HistoryComparison`: each keeps its document
    /// while the other tab is shown, so switching back draws it in the same frame.
    changes_comparison: Entity<ComparisonPane>,
    history_comparison: Entity<ComparisonPane>,
    /// The open stash's file, in the Changes tab while the stash pane covers the lists (C#: `StashComparison`).
    stash_comparison: Entity<ComparisonPane>,
    /// The window's own focus: the lists' keys, and where focus returns from a flyout.
    focus: FocusHandle,
    /// The dialog over the window (nothing drawn while no dialog is open).
    dialog_host: Entity<DialogHost>,

    /// An F5 runs (between `RefreshStarted` and `Refreshed`).
    refresh_pending: bool,
    /// The last open failed (the comparison column says so; the error is in the status row).
    open_failed: bool,
    milestones: Milestones,
    selection_shown: SelectionShown,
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
        let stash_workflow = controller.read(cx).stashes().read(cx).comparison().clone();
        let stash_comparison = cx.new(|cx| ComparisonPane::new(stash_workflow, cx));
        let focus = cx.focus_handle();
        let selection_shown = SelectionShown::default();
        // The registry first: the areas observe it (their bound commands).
        cx.set_global(crate::dialogs::DialogCommands(commands.clone()));
        let title_bar = cx.new(|cx| TitleBar::new(controller.clone(), title.clone(), focus.clone(), window, cx));
        let status_bar = cx.new(|cx| StatusBar::new(status, cx));
        let changes_tab = cx
            .new(|cx| ChangesTab::new(shell.clone(), controller.clone(), changes.clone(), selection_shown.clone(), cx));
        let history_tab = cx.new(|cx| HistoryTab::new(history.clone(), selection_shown.clone(), cx));
        let cherry_pick_banner = {
            let banner = shell.read(cx).cherry_pick().clone();
            cx.new(|cx| CherryPickBannerView::new(banner, cx))
        };
        let submodule_detail = {
            let list = controller.read(cx).submodule_list().clone();
            cx.new(|cx| SubmoduleDetailView::new(list, cx))
        };
        let mut subscriptions = vec![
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
        subscriptions.push(activation);
        window.focus(&focus, cx);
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
            commands,
            title_bar,
            status_bar,
            changes_tab,
            history_tab,
            cherry_pick_banner,
            submodule_detail,
            changes_comparison,
            history_comparison,
            stash_comparison,
            focus,
            dialog_host,
            refresh_pending: false,
            open_failed: false,
            milestones: Milestones::default(),
            selection_shown,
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
        // The selectors' commands update the title bar only, never the window: a shortcut runs them while the window
        // is being updated (its key handler), where updating it again would panic.
        let title_bar = self.title_bar.clone();
        let flyout = |kind: FlyoutKind| {
            let title_bar = title_bar.clone();
            CommandHandler::new(move |window, cx| {
                title_bar.update(cx, |title_bar, cx| title_bar.toggle_flyout(kind, window, cx));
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
            (repository_commands::SHOW_REPOSITORIES, flyout(FlyoutKind::Repository)),
            (repository_commands::SHOW_WORKTREES, flyout(FlyoutKind::Worktree)),
            (repository_commands::SHOW_BRANCHES, flyout(FlyoutKind::Branch)),
            (repository_commands::SHOW_SYNC_MENU, {
                let title_bar = title_bar.clone();
                CommandHandler::new(move |window, cx| {
                    title_bar.update(cx, |title_bar, cx| title_bar.open_sync_menu(window, cx));
                })
            }),
        ];
        self.commands.update(cx, |commands, cx| {
            for (id, handler) in handlers {
                commands.set_handler(id, handler, cx);
            }
        });
    }

    fn view(&self, cx: &App) -> WorkspaceView {
        self.controller.read(cx).view()
    }

    fn tab(&self, cx: &App) -> Tab {
        Tab::from(self.view(cx))
    }

    /// The stash pane covers the Changes lists, so its file's comparison takes the Changes comparison's place.
    fn stash_open(&self, cx: &App) -> bool {
        self.controller.read(cx).stashes().read(cx).is_open()
    }

    fn active_pane(&self, cx: &App) -> Entity<ComparisonPane> {
        match self.view(cx) {
            WorkspaceView::Changes if self.stash_open(cx) => self.stash_comparison.clone(),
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
        self.history_tab.update(cx, |history, cx| history.focus_search(window, cx));
    }

    // ---------------------------------------------------------------------------------------------------------
    // Keys

    /// A dialog is open: the lists and shortcuts behind it are out of reach (C#: `KeyboardShortcuts` is suspended).
    fn dialog_open(&self, cx: &App) -> bool {
        self.shell.read(cx).dialogs().read(cx).is_open()
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.dialog_open(cx) {
            return;
        }
        match self.tab(cx) {
            Tab::Changes => self.changes_tab.update(cx, |changes, cx| changes.move_selection(delta, cx)),
            Tab::History => self.history_tab.update(cx, |history, cx| history.move_selection(delta, cx)),
        }
    }

    fn on_next_row(&mut self, _: &SelectNextRow, _window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(1, cx);
    }

    fn on_prev_row(&mut self, _: &SelectPrevRow, _window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(-1, cx);
    }

    /// Unhandled keys reach the command registry (C#: `KeyboardShortcuts`).
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open(cx) {
            return;
        }
        // Escape dismisses the sync button's commits card (it is not on the focus path).
        if event.keystroke.key == "escape"
            && !event.keystroke.modifiers.modified()
            && self.title_bar.update(cx, |title_bar, cx| title_bar.dismiss_card(cx))
        {
            cx.stop_propagation();
            return;
        }
        // Esc, Backspace, Alt+Left and Enter in the stash pane and the Submodules list (agent C).
        if self.tab(cx) == Tab::Changes && self.changes_tab.update(cx, |tab, cx| tab.handle_key(event, cx)) {
            cx.stop_propagation();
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
        if self.selection_shown.take() {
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
    // For the bench and the view tests (read-only)

    /// The Changes tab's comparison pane.
    pub fn changes_comparison(&self) -> Option<&Entity<ComparisonPane>> {
        Some(&self.changes_comparison)
    }

    /// The History tab's comparison pane.
    pub fn history_comparison(&self) -> Option<&Entity<ComparisonPane>> {
        Some(&self.history_comparison)
    }

    /// A submodule's detail is in the comparison column (C#: `MainWindow.ShowComparison`).
    pub fn shows_submodule_detail(&self, cx: &App) -> bool {
        self.tab(cx) == Tab::Changes && !self.stash_open(cx) && self.submodule_detail.read(cx).is_shown(cx)
    }

    /// The open stash's comparison pane.
    pub fn stash_comparison(&self) -> Option<&Entity<ComparisonPane>> {
        Some(&self.stash_comparison)
    }

    /// The areas, for tests that drive one.
    pub fn title_bar(&self) -> &Entity<TitleBar> {
        &self.title_bar
    }

    pub fn status_bar(&self) -> &Entity<StatusBar> {
        &self.status_bar
    }

    pub fn changes_tab(&self) -> &Entity<ChangesTab> {
        &self.changes_tab
    }

    pub fn history_tab(&self) -> &Entity<HistoryTab> {
        &self.history_tab
    }

    pub fn shell(&self) -> &Entity<ShellViewModel> {
        &self.shell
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
        match list {
            "unstaged" => {
                self.changes_tab.update(cx, |changes, cx| changes.scroll_into_view(ChangeSection::Unstaged, index, cx))
            }
            "staged" => {
                self.changes_tab.update(cx, |changes, cx| changes.scroll_into_view(ChangeSection::Staged, index, cx))
            }
            "commit" => {
                self.history_tab.update(cx, |history, cx| history.scroll_into_view(HistoryList::Commits, index, cx))
            }
            _ => self.history_tab.update(cx, |history, cx| history.scroll_into_view(HistoryList::Files, index, cx)),
        }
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

    /// Window bounds of the clickable things (see `views::probe`).
    pub fn bounds(&self, cx: &mut App) -> UiBounds {
        UiBounds::of(cx)
    }

    // ---------------------------------------------------------------------------------------------------------
    // Layout

    /// The body under the chrome: the sidebar (tab strip over the shown tab), the seam, the comparison column.
    fn render_body(&self, tab: Tab, palette: &Palette, cx: &App) -> impl IntoElement + use<> {
        let controller = self.controller.read(cx);
        let has_session = controller.has_session();
        let changes_count = controller.session().map(|session| session.status.changes.len());
        // C#: `MainWindow.ShowComparison`: History's, else the open stash's, else a submodule's detail, else Changes'.
        let pane = has_session.then(|| match tab {
            Tab::History => self.history_comparison.clone().into_any_element(),
            Tab::Changes if self.stash_open(cx) => self.stash_comparison.clone().into_any_element(),
            Tab::Changes if self.submodule_detail.read(cx).is_shown(cx) => {
                self.submodule_detail.clone().into_any_element()
            }
            Tab::Changes => self.changes_comparison.clone().into_any_element(),
        });
        let message = if has_session || controller.is_opening() {
            None
        } else {
            welcome::column_message(self.open_failed, self.shell.read(cx).show_welcome(cx))
        };
        let shown = match tab {
            Tab::Changes => area(&self.changes_tab, ChangesTab::area_style()).into_any_element(),
            Tab::History => area(&self.history_tab, HistoryTab::area_style()).into_any_element(),
        };
        div()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .flex()
            .flex_row()
            .child(
                div()
                    .w(px(382.))
                    .flex_none()
                    .h_full()
                    .flex()
                    .flex_col()
                    .bg(palette.panel_bg)
                    .child(SidebarTabs { current: tab, changes_count })
                    .child(shown),
            )
            .child(splitter::seam(palette))
            .child(div().flex_1().min_w(px(0.)).h_full().bg(palette.surface_bg).children(match (pane, message) {
                (Some(pane), _) => Some(div().size_full().child(pane).into_any_element()),
                (None, Some(message)) => Some(welcome::message_view(message, palette).into_any_element()),
                (None, None) => None,
            }))
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.tab(cx);
        // The probes of the cached areas this frame shows stay; everything else is drawn again (views::probe).
        let shown_tab = match tab {
            Tab::Changes => self.changes_tab.entity_id(),
            Tab::History => self.history_tab.entity_id(),
        };
        UiBounds::of(cx).begin_frame(&[self.status_bar.entity_id(), shown_tab]);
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
            // Level 1: the chrome band (title and status rows).
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .h(px(68.))
                    .flex()
                    .flex_col()
                    .bg(palette.chrome_bg)
                    .text_color(palette.chrome_text)
                    .child(self.title_bar.clone())
                    .child(area(&self.status_bar, StatusBar::area_style())),
            )
            // Level 2: a stopped cherry-pick's band across the window.
            .child(div().flex_none().w_full().child(self.cherry_pick_banner.clone()))
            // Level 3: sidebar, seam, comparison.
            .child(self.render_body(tab, &palette, cx))
            .children(crate::views::title_bar::app_icon(&palette, cx))
            .children(crate::views::title_bar::chrome::resize_edges(
                crate::views::title_bar::chrome::Chrome::current(),
                window,
            ))
            .child(self.dialog_host.clone())
            .child(self.frame_marker(cx))
    }
}
