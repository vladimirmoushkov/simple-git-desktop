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
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, KeyDownEvent, Render, Subscription, Task,
    Window, actions, div, prelude::*, px,
};
use sgd_core::Commit;
use sgd_workspace::blame_state::{self, BlameSource, BlameTarget};
use sgd_workspace::commands::{
    CommandHandler, CommandRegistry, changes_commands, history_commands, repository_commands, workspace_commands,
};
use sgd_workspace::file_view::FileRequest;
use sgd_workspace::shell::{ShellViewModel, TitleBarViewModel};
use sgd_workspace::workflow::{
    ChangeSection, ChangesWorkflow, FindEvent, FoundView, HistoryEvent, HistoryWorkflow, StashPage,
    WorkspaceController, WorkspaceEvent, WorkspaceView, file_history_refusal, show_file_history,
};

use crate::comparison::{BlameLinks, BlameOpening, ComparisonPane, FileHead};
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::controls::access_keys::AccessKeys;
use crate::controls::button::tab_moved_focus;
use crate::dialogs::DialogHost;
use crate::kit::UiBounds;
use crate::palette::Palette;
use crate::views::changes::ChangesTab;
use crate::views::cherry_pick_banner::CherryPickBannerView;
use crate::views::history::{HistoryList, HistoryTab};
use crate::views::interrupted_merge_banner::InterruptedMergeBannerView;
use crate::views::merge_banner::MergeBannerView;
use crate::views::rows::Step;
use crate::views::sidebar::SidebarTabs;
use crate::views::splitter::{self, SidebarLayout, SidebarWidth, Splitter, SplitterDrag, WidthChanged};
use crate::views::status_bar::StatusBar;
use crate::views::stopped_switch_banner::StoppedSwitchBannerView;
use crate::views::submodules::detail::SubmoduleDetailView;
use crate::views::title_bar::{
    TitleBar,
    chrome::{Chrome, WINDOW_TITLE},
};
use crate::views::welcome::WelcomeView;
use crate::views::{SelectionShown, ages, area};

pub use crate::views::sidebar::Tab;
pub use crate::views::title_bar::FlyoutKind;

actions!(
    sg_workspace,
    [SelectNextRow, SelectPrevRow, ExtendNextRow, ExtendPrevRow, NextTabStop, PreviousTabStop, ShowContextMenu]
);

/// Home, End, Page Up and Page Down in a list; with Shift the selection grows to there.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = sg_workspace, no_json)]
struct JumpToRow {
    step: Step,
    extend: bool,
}

/// The button that closes what "Find in files" shows beside its list.
const BACK_TO_RESULTS: &str = "Back to the search results";

/// Up and down move the selection of the shown list (the lists' own keys in C#); Tab and Shift+Tab move through the
/// window's tab stops (a dialog's own bindings, in its deeper context, win while one is open). Every other shortcut is
/// a command (`sgd_workspace::commands`), dispatched by the root's key handler.
pub fn bind_keys(cx: &mut App) {
    use gpui::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("down", SelectNextRow, Some("SgWorkspace")),
        KeyBinding::new("up", SelectPrevRow, Some("SgWorkspace")),
        KeyBinding::new("shift-down", ExtendNextRow, Some("SgWorkspace")),
        KeyBinding::new("shift-up", ExtendPrevRow, Some("SgWorkspace")),
        KeyBinding::new("tab", NextTabStop, Some("SgWorkspace")),
        KeyBinding::new("shift-tab", PreviousTabStop, Some("SgWorkspace")),
        // The menu key and Shift+F10 open the context menu of the row the lists have selected (C#: Avalonia opens the
        // focused control's `ContextFlyout`).
        KeyBinding::new("menu", ShowContextMenu, Some("SgWorkspace")),
        KeyBinding::new("shift-f10", ShowContextMenu, Some("SgWorkspace")),
    ]);
    for (key, with_shift, step) in [
        ("home", "shift-home", Step::First),
        ("end", "shift-end", Step::Last),
        ("pageup", "shift-pageup", Step::Pages(-1)),
        ("pagedown", "shift-pagedown", Step::Pages(1)),
    ] {
        cx.bind_keys([
            KeyBinding::new(key, JumpToRow { step, extend: false }, Some("SgWorkspace")),
            KeyBinding::new(with_shift, JumpToRow { step, extend: true }, Some("SgWorkspace")),
        ]);
    }
    splitter::bind_keys(cx);
    crate::views::sidebar::bind_keys(cx);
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

/// A pane F6 visits (`Workspace::panes`).
struct Pane {
    /// Focus on any of these (or inside them) means focus is in the pane.
    within: Vec<FocusHandle>,
    /// Where F6 takes focus in it; none: the pane is skipped.
    target: Option<FocusHandle>,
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
    merge_banner: Entity<MergeBannerView>,
    interrupted_merge_banner: Entity<InterruptedMergeBannerView>,
    stopped_switch_banner: Entity<StoppedSwitchBannerView>,
    /// A submodule's commits in place of the comparison (C#: `MainWindow`'s `SubmoduleDetail`).
    submodule_detail: Entity<SubmoduleDetailView>,
    /// One pane per tab, like the C# window's `ChangesComparison` and `HistoryComparison`: each keeps its document
    /// while the other tab is shown, so switching back draws it in the same frame.
    changes_comparison: Entity<ComparisonPane>,
    history_comparison: Entity<ComparisonPane>,
    compare_comparison: Entity<ComparisonPane>,
    /// The open stash's file, in the Changes tab while the stash pane covers the lists (C#: `StashComparison`).
    stash_comparison: Entity<ComparisonPane>,
    /// The sidebar column's focus (a tab stop): the lists' keys, and where focus returns from a flyout. The column
    /// is where C#'s sidebar lists are, so Tab reaches it between the status row and the comparison; every
    /// descendant's focus counts as "in the sidebar" (F6).
    focus: FocusHandle,
    /// The areas F6 moves between hold focus handles that only mark them (C#: `IsKeyboardFocusWithin` of the title,
    /// the sidebar and the comparison).
    title_scope: FocusHandle,
    comparison_scope: FocusHandle,
    /// The tab strip's focus (one tab stop; Left and Right switch the tab).
    tabs_focus: FocusHandle,
    refresh_focus: FocusHandle,
    /// The "Find in files" button beside it.
    find_focus: FocusHandle,
    /// The sidebar's width and its splitter (`views::splitter`); the width is kept in the settings once it stops moving.
    sidebar: Entity<SidebarWidth>,
    splitter: Entity<Splitter>,
    save_width: Task<()>,
    /// What the window shows while no checkout is open.
    welcome: Entity<WelcomeView>,
    /// Until the user types or clicks, the first open (or the welcome view) places focus (C#: `_initialFocusPending`).
    initial_focus_pending: bool,
    /// Alt is held: the access keys draw underlined (the window draws again when it changes).
    alt_down: bool,
    /// The dialog over the window (nothing drawn while no dialog is open).
    dialog_host: Entity<DialogHost>,

    /// An F5 runs (between `RefreshStarted` and `Refreshed`).
    refresh_pending: bool,
    milestones: Milestones,
    selection_shown: SelectionShown,
    /// Events of the frame being rendered; the root's painted marker sends them after the frame is presented.
    frame_events: Rc<std::cell::RefCell<Vec<ShellEvent>>>,
    /// What the window is called now (`name_window`).
    window_title: String,
    /// Keeps the ages in the rows going while the window is visible.
    ages: Option<Task<()>>,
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
        // On Linux the compositor can change the frame even when the OS color scheme stays the same.
        #[cfg(target_os = "linux")]
        window.observe_window_appearance(|window, _| window.refresh()).detach();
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
        // One layout choice for every comparison pane, kept in the settings (C#: `ComparisonPane.OnLayoutPicked`).
        crate::comparison::share_layout(shell.read(cx).settings().clone(), cx);
        let changes_comparison = cx.new(|cx| ComparisonPane::new(changes_workflow, cx));
        let lines = shell.read(cx).changes_actions().read(cx).lines().clone();
        changes_comparison.update(cx, |pane, cx| pane.set_line_staging(lines, cx));
        let history_comparison = cx.new(|cx| ComparisonPane::new(history_workflow, cx));
        let compare = controller.read(cx).compare().clone();
        let compare_workflow = compare.read(cx).comparison().clone();
        let compare_comparison = cx.new(|cx| ComparisonPane::new(compare_workflow, cx));
        let stash_workflow = controller.read(cx).stashes().read(cx).comparison().clone();
        let stash_comparison = cx.new(|cx| ComparisonPane::new(stash_workflow, cx));
        let focus = cx.focus_handle().tab_stop(true);
        let selection_shown = SelectionShown::default();
        // The registry and the sidebar's width first: the areas read them (their bound commands, the columns that
        // follow the sidebar).
        cx.set_global(crate::dialogs::DialogCommands(commands.clone()));
        let sidebar = {
            let saved = shell.read(cx).settings().read(cx).current().sidebar_width;
            cx.new(|_| SidebarWidth::restored(saved))
        };
        cx.set_global(SidebarLayout(sidebar.clone()));
        let splitter = cx.new(|cx| Splitter::new(sidebar.clone(), cx));
        let welcome = cx.new(|cx| WelcomeView::new(shell.clone(), cx));
        let title_bar = cx.new(|cx| TitleBar::new(controller.clone(), title.clone(), focus.clone(), window, cx));
        let operations = shell.read(cx).operations().clone();
        let status_bar = cx.new(|cx| StatusBar::new(status, operations, cx));
        let changes_tab = cx.new(|cx| {
            ChangesTab::new(
                shell.clone(),
                controller.clone(),
                changes.clone(),
                selection_shown.clone(),
                focus.clone(),
                cx,
            )
        });
        let find = controller.read(cx).find().clone();
        let history_tab = cx.new(|cx| {
            HistoryTab::new(history.clone(), compare, find.clone(), selection_shown.clone(), focus.clone(), cx)
        });
        let history_actions = shell.read(cx).history_actions().clone();
        history_tab.update(cx, |tab, cx| tab.connect_find(history_actions, window, cx));
        let cherry_pick_banner = {
            let banner = shell.read(cx).cherry_pick().clone();
            cx.new(|cx| CherryPickBannerView::new(banner, cx))
        };
        let merge_banner = {
            let controller = controller.clone();
            cx.new(|cx| MergeBannerView::new(controller, cx))
        };
        let interrupted_merge_banner = {
            let banner = shell.read(cx).interrupted_merge().clone();
            cx.new(|cx| InterruptedMergeBannerView::new(banner, cx))
        };
        let stopped_switch_banner = {
            let banner = shell.read(cx).stopped_switch().clone();
            cx.new(|cx| StoppedSwitchBannerView::new(banner, cx))
        };
        let submodule_detail = {
            let list = controller.read(cx).submodule_list().clone();
            cx.new(|cx| SubmoduleDetailView::new(list, cx))
        };
        ages::count_by(controller.read(cx).clock().clone(), cx);
        let mut subscriptions = vec![
            cx.subscribe_in(&find, window, |this, _, event: &FindEvent, window, cx| this.on_find(*event, window, cx)),
            cx.subscribe(&controller, |this, _, event: &WorkspaceEvent, cx| this.on_workspace_event(event, cx)),
            // The window is named after the open repository: the list of windows and the taskbar tell them apart.
            cx.observe_in(&controller, window, |this, _, window, cx| this.name_window(window, cx)),
            cx.observe(&sidebar, |_, _, cx| cx.notify()),
            cx.subscribe(&sidebar, |this, _, _: &WidthChanged, cx| this.save_sidebar_width_soon(cx)),
            // The welcome view takes over when nothing is open; its first action is where focus starts.
            cx.observe(&shell, |_, _, cx| cx.notify()),
            cx.subscribe_in(&history, window, |this, _, event: &HistoryEvent, window, cx| match event {
                HistoryEvent::CommitsApplied | HistoryEvent::SearchResultsApplied => {
                    this.milestones.history_rows = true;
                    cx.notify();
                }
                HistoryEvent::FilesApplied => {
                    this.milestones.history_files = true;
                    cx.notify();
                }
                // (from wherever it was asked for: a menu gives the keyboard back to its own place first)
                HistoryEvent::CommitsAsked => {
                    // A whole file in History's pane would cover the comparison of what is selected now.
                    for pane in [&this.history_comparison, &this.compare_comparison] {
                        pane.update(cx, |pane, cx| pane.close_file(window, cx));
                    }
                    window.focus(&this.focus, cx);
                }
                HistoryEvent::UnpushedApplied
                | HistoryEvent::PagingChanged
                | HistoryEvent::MissingApplied
                | HistoryEvent::BranchesApplied
                | HistoryEvent::ReadBusy => {}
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
                        shell.window_deactivated(cx);
                    }
                });
            })
        };
        subscriptions.push(activation);
        let this = cx.weak_entity();
        subscriptions.push(window.observe_window_visibility(move |visibility, window, cx| {
            this.update(cx, |this, cx| {
                this.ages = visibility.is_visible().then(|| ages::redraw(window, cx));
            })
            .ok();
            window.refresh();
        }));
        // Nothing focused (the focused element left the tree: a closed flyout's row, a button that went away): focus
        // returns to where the keyboard is at home, so the window's shortcuts keep working.
        subscriptions.push(cx.on_focus_lost(window, |this, window, cx| this.restore_focus(window, cx)));
        // "Blame" is offered by what the shown comparison is of.
        for comparison in controller.read(cx).all_comparisons().clone() {
            subscriptions.push(cx.observe(&comparison, |this, _, cx| {
                this.commands.update(cx, |commands, cx| commands.refresh(history_commands::BLAME, cx));
            }));
        }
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
            merge_banner,
            interrupted_merge_banner,
            stopped_switch_banner,
            submodule_detail,
            changes_comparison,
            history_comparison,
            compare_comparison,
            stash_comparison,
            focus,
            title_scope: cx.focus_handle(),
            comparison_scope: cx.focus_handle(),
            tabs_focus: cx.focus_handle().tab_stop(true),
            refresh_focus: cx.focus_handle().tab_stop(true),
            find_focus: cx.focus_handle().tab_stop(true),
            sidebar,
            splitter,
            save_width: Task::ready(()),
            welcome,
            initial_focus_pending: true,
            alt_down: false,
            dialog_host,
            refresh_pending: false,
            milestones: Milestones::default(),
            selection_shown,
            frame_events: Rc::default(),
            window_title: WINDOW_TITLE.to_string(),
            ages: window.is_visible().then(|| ages::redraw(window, cx)),
            _subscriptions: subscriptions,
        };
        this.attach_view_commands(cx);
        shell.update(cx, |shell, cx| shell.start(repository.as_deref(), cx));
        this
    }

    /// The window's title: "atlas · Simple Git Desktop" (C#: `MainWindow.OnWorkspaceChanged`).
    fn name_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = match self.controller.read(cx).session() {
            Some(session) => format!("{} · {WINDOW_TITLE}", session.repository_name()),
            None => WINDOW_TITLE.to_string(),
        };
        if self.window_title != title {
            window.set_window_title(&title);
            self.window_title = title;
        }
    }

    fn on_workspace_event(&mut self, event: &WorkspaceEvent, cx: &mut Context<Self>) {
        match event {
            WorkspaceEvent::Opened => {
                self.milestones.usable = true;
                cx.notify();
            }
            WorkspaceEvent::OpenFailed(message) => {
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
            (workspace_commands::NEXT_PANE, view(|this, window, cx| this.move_pane_focus(1, window, cx))),
            (workspace_commands::PREVIOUS_PANE, view(|this, window, cx| this.move_pane_focus(-1, window, cx))),
            (
                history_commands::NEXT_CHANGE,
                view(|this, _, cx| this.active_pane(cx).update(cx, |pane, cx| pane.next_change(cx))),
            ),
            (
                history_commands::PREVIOUS_CHANGE,
                view(|this, _, cx| this.active_pane(cx).update(cx, |pane, cx| pane.previous_change(cx))),
            ),
            (history_commands::BLAME, {
                // (the controller and not the window is read: the registry asks while the window is updated too)
                let (when, why) = (self.controller.clone(), self.controller.clone());
                view(|this, window, cx| this.blame_file(window, cx))
                    .when(move |cx| blame_refusal(&when, cx).is_none())
                    .disabled_reason(move |cx| blame_refusal(&why, cx).map(str::to_string))
            }),
            (history_commands::FIND, view(|this, window, cx| this.find_match(false, window, cx))),
            (history_commands::FIND_PREVIOUS, view(|this, window, cx| this.find_match(true, window, cx))),
            (history_commands::SEARCH, view(|this, window, cx| this.focus_search(window, cx))),
            (changes_commands::SHOW_CONFLICTS, view(|this, window, cx| this.show_conflicts(window, cx))),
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

    /// Every comparison pane, in the order of `WorkspaceController::all_comparisons`.
    pub fn comparison_panes(&self) -> [&Entity<ComparisonPane>; 4] {
        [&self.changes_comparison, &self.stash_comparison, &self.history_comparison, &self.compare_comparison]
    }

    /// "Find in files" is the page of the History tab.
    fn shows_find(&self, cx: &App) -> bool {
        self.view(cx) == WorkspaceView::History && self.history_tab.read(cx).finding(cx)
    }

    /// ... and no file of it is shown beside the list: there is no comparison to act on.
    fn shows_find_placeholder(&self, cx: &App) -> bool {
        self.shows_find(cx) && !self.history_comparison.read(cx).shows_file()
    }

    /// The column beside "Find in files" follows the page: a chosen line is shown in its file, which goes away with
    /// the page and with the answer it was chosen from.
    fn on_find(&mut self, event: FindEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            FindEvent::Shown if self.controller.read(cx).find().read(cx).shown_in() == FoundView::Blame => {
                self.blame_found(window, cx);
                window.focus(&self.focus, cx);
            }
            FindEvent::Shown => self.show_found(window, cx),
            FindEvent::Blamed => self.blame_found(window, cx),
            FindEvent::PageChanged => self.close_found(window, cx),
            FindEvent::RowsChanged if self.controller.read(cx).find().read(cx).shown().is_none() => {
                if self.controller.read(cx).find().read(cx).is_open() {
                    self.close_found(window, cx);
                }
            }
            FindEvent::RowsChanged | FindEvent::FoundAgain | FindEvent::Asked => {}
        }
        cx.notify();
    }

    fn close_found(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history_comparison.update(cx, |pane, cx| pane.close_file(window, cx));
    }

    /// Shows the file of the chosen line at that line, every match of it marked. The keyboard stays in the list.
    fn show_found(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let find = self.controller.read(cx).find().read(cx);
        let (Some((file, line)), Some((git, location))) = (find.shown(), find.source()) else { return };
        if !file.path_is_text {
            // (the view names a file by its text)
            self.close_found(window, cx);
            return;
        }
        let commit = find.commit();
        let as_of = commit.map_or_else(|| "In the working folder".to_string(), |commit| commit.caption());
        let request = FileRequest {
            path: file.path.clone(),
            commit: commit.map(|commit| commit.id.clone()),
            line: u32::try_from(line.number).ok(),
        };
        // Of a line that was cut only the column of its first match says how far in the kept part begins.
        let marks: Vec<(u32, std::ops::Range<usize>)> = file
            .lines
            .iter()
            .filter_map(|line| {
                let first = line.marks.first()?.start;
                let before = if line.starts_later { (line.column as usize).saturating_sub(1 + first) } else { 0 };
                Some((u32::try_from(line.number).ok()?, line, before))
            })
            .flat_map(|(number, line, before)| {
                line.marks.iter().map(move |mark| (number, before + mark.start..before + mark.end))
            })
            .collect();
        let head = FileHead { back: BACK_TO_RESULTS, as_of: as_of.into(), keyboard: Some(self.focus.clone()) };
        self.history_comparison.update(cx, |pane, cx| {
            pane.show_file(git, location, request, head, window, cx);
            pane.mark_in_file(marks, cx);
        });
        window.focus(&self.focus, cx);
    }

    /// "Blame" of a row of "Find in files": who last changed each line of its file, at the row's line.
    fn blame_found(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let find = self.controller.read(cx).find().read(cx);
        let (Some((file, line)), Some((git, location))) = (find.shown(), find.source()) else { return };
        let (path, on_disk) = (file.path.clone(), find.commit().is_none());
        let target = BlameTarget {
            path: path.clone(),
            commit: find.commit().map(|commit| commit.id.clone()),
            line: u32::try_from(line.number).ok(),
        };
        let head = self.controller.read(cx).session().and_then(|session| session.status.head.clone());
        let source = BlameSource { git, location, head, operations: self.shell.read(cx).operations().clone() };
        let (of_commit, of_file) = (self.controller.clone(), self.shell.read(cx).history_actions().clone());
        let (refused, refused_path) = (of_file.clone(), path.clone());
        let links = BlameLinks {
            show_commit: Rc::new(move |id, path, _, cx| show_in_history(&of_commit, &id, &path, cx)),
            show_file_history: Rc::new(move |id, _, cx| {
                of_file.update(cx, |actions, cx| actions.show_found_history(&path, on_disk, id.as_deref(), cx));
            }),
            no_file_history: Rc::new(move |cx| refused.read(cx).found_history_blocked(&refused_path, on_disk, cx)),
        };
        let view = FileHead { back: BACK_TO_RESULTS, as_of: Default::default(), keyboard: Some(self.focus.clone()) };
        self.history_comparison.update(cx, |pane, cx| pane.show_blame_of(source, target, view, links, window, cx));
    }

    /// The column beside "Find in files" while no file is shown there.
    fn find_column(&self, palette: &Palette, cx: &App) -> gpui::AnyElement {
        let find = self.controller.read(cx).find().read(cx);
        let message = match find.shown() {
            Some((file, _)) if !file.path_is_text => {
                Some("This name is not valid text, so the file can't be shown here")
            }
            // (without a line in the list there is none to choose)
            _ => {
                find.files().iter().any(|file| !file.lines.is_empty()).then_some("Choose a line to see it in its file")
            }
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.))
            .text_size(px(12.))
            .text_color(palette.text_muted)
            .children(message.map(|message| crate::controls::a11y::text("find-shown", message)))
            .into_any_element()
    }

    fn active_pane(&self, cx: &App) -> Entity<ComparisonPane> {
        let [changes, stash, history, compare] = self.comparison_panes();
        let pane = match self.view(cx) {
            WorkspaceView::Changes if self.stash_open(cx) => stash,
            WorkspaceView::Changes => changes,
            WorkspaceView::History if self.controller.read(cx).compare().read(cx).is_open() => compare,
            WorkspaceView::History => history,
        };
        pane.clone()
    }

    /// The panes F6 visits, in order (C#: `MainWindow.MovePaneFocus`): title, sidebar, comparison; with nothing open,
    /// title and the welcome view. A pane has the handles that mean "focus is in it" and the one it takes focus on
    /// (none: skipped, as C# skips a target that is hidden or disabled).
    fn panes(&self, cx: &App) -> Vec<Pane> {
        let title = Pane { within: vec![self.title_scope.clone()], target: self.title_target(cx) };
        if self.shell.read(cx).show_welcome(cx) {
            let welcome = self.welcome.read(cx);
            [title, Pane { within: welcome.tab_stops(cx), target: Some(welcome.focus_target()) }].into()
        } else {
            // A submodule's detail takes the comparison's place (C#: `submodule ? SubmoduleDetail.FocusTarget :
            // ActiveComparison.Diff`); the column's scope holds whichever is shown.
            let comparison = if self.shows_submodule_detail(cx) {
                self.submodule_detail.read(cx).focus_target(cx)
            } else if self.shows_find_placeholder(cx) {
                None
            } else {
                Some(self.active_pane(cx).read(cx).focus_handle(cx))
            };
            vec![
                title,
                Pane { within: vec![self.focus.clone()], target: Some(self.focus.clone()) },
                Pane { within: vec![self.comparison_scope.clone()], target: comparison },
            ]
        }
    }

    /// Where F6 takes focus in the title: the repository chip (`TitleBar::focus_target`).
    fn title_target(&self, cx: &App) -> Option<FocusHandle> {
        self.title_bar.read(cx).focus_target(cx)
    }

    /// F6 (`direction` 1) and Shift+F6 (-1): the next or previous pane. From outside every pane (the status row, a
    /// dialog's button that went away) F6 goes to the first and Shift+F6 to the last.
    fn move_pane_focus(&mut self, direction: isize, window: &mut Window, cx: &mut Context<Self>) {
        let panes = self.panes(cx);
        let count = panes.len() as isize;
        let current =
            panes.iter().position(|pane| pane.within.iter().any(|handle| handle.contains_focused(window, cx)));
        let next = match current {
            None if direction > 0 => 0,
            None => count - 1,
            Some(current) => (current as isize + direction + count) % count,
        };
        for attempt in 0..count {
            let index = (next + attempt * direction + count * 2) % count;
            if let Some(target) = &panes[index as usize].target {
                window.focus(target, cx);
                return;
            }
        }
    }

    /// Nothing has focus any more (see `on_focus_lost`): the closest ancestor that can take it, else where the keyboard
    /// is at home: the welcome view's first action, the file that is open over the comparison (a key in the lists would
    /// close it), or the sidebar's lists.
    fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let home = if self.shell.read(cx).show_welcome(cx) {
            self.welcome.read(cx).focus_target()
        } else if !self.shows_submodule_detail(cx) && self.active_pane(cx).read(cx).shows_file() {
            self.active_pane(cx).read(cx).focus_handle(cx)
        } else {
            self.focus.clone()
        };
        let target = window.focus_lost_restore_target(cx).unwrap_or(home);
        window.focus(&target, cx);
    }

    /// Start-up focus on the welcome view's first action (C#: `PlaceInitialFocus`): only until the user types or
    /// clicks, and never taken from something else (a dialog at start-up).
    fn place_initial_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.initial_focus_pending || self.dialog_open(cx) || !self.shell.read(cx).show_welcome(cx) {
            return;
        }
        let target = self.welcome.read(cx).focus_target();
        if !target.is_focused(window) {
            window.focus(&target, cx);
        }
    }

    /// Keeps the sidebar's width in the settings once it has stopped moving for a moment.
    fn save_sidebar_width_soon(&mut self, cx: &mut Context<Self>) {
        let width = self.sidebar.read(cx).width();
        let settings = self.shell.read(cx).settings().clone();
        self.save_width = cx.spawn(async move |_, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
            settings.update(cx, |store, cx| store.update_in(cx, |s| s.sidebar_width = Some(f64::from(width.round()))));
        });
    }

    /// "Resolve" in the header: the Changes lists, from whatever is shown, at the first file in conflict.
    fn show_conflicts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller.read(cx);
        let (stashes, submodules) = (controller.stashes().clone(), controller.submodule_list().clone());
        stashes.update(cx, |stashes, cx| stashes.close(cx));
        submodules.update(cx, |submodules, cx| submodules.close(cx));
        self.controller.update(cx, |controller, cx| controller.set_view(WorkspaceView::Changes, cx));
        self.changes_tab.update(cx, |changes, cx| changes.select_first_conflict(cx));
        window.focus(&self.focus, cx);
    }

    fn find_match(&self, previous: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.shows_submodule_detail(cx) && !self.shows_find_placeholder(cx) {
            self.active_pane(cx).update(cx, |pane, cx| pane.move_match(previous, window, cx));
        }
    }

    /// "Blame": who last changed each line of the file whose comparison is shown, in that comparison's place.
    fn blame_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // ("Find in files" covers that comparison, and has its own)
        if self.shows_submodule_detail(cx) || self.shows_find(cx) {
            return;
        }
        let back = match self.view(cx) {
            WorkspaceView::Changes => "Back to changes",
            WorkspaceView::History if self.controller.read(cx).compare().read(cx).is_open() => "Back to the comparison",
            WorkspaceView::History => "Back to History",
        };
        let operations = self.shell.read(cx).operations().clone();
        let (of_commit, of_file, refused) = (self.controller.clone(), self.controller.clone(), self.controller.clone());
        let links = BlameLinks {
            show_commit: Rc::new(move |id, path, _, cx| show_in_history(&of_commit, &id, &path, cx)),
            show_file_history: Rc::new(move |id, _, cx| show_file_history(&of_file, id.as_deref(), cx)),
            no_file_history: Rc::new(move |cx| file_history_refusal(&refused, cx)),
        };
        let opening = BlameOpening { back, operations, links };
        self.active_pane(cx).update(cx, |pane, cx| pane.show_blame(opening, window, cx));
    }

    /// Primary+F is local to the comparison while it has focus. Everywhere else it searches History.
    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.comparison_scope.contains_focused(window, cx) && !self.shows_submodule_detail(cx) {
            self.active_pane(cx).update(cx, |pane, cx| pane.open_find(window, cx));
            return;
        }
        let compare = self.controller.read(cx).compare().clone();
        compare.update(cx, |compare, cx| compare.close(cx));
        let find = self.controller.read(cx).find().clone();
        find.update(cx, |find, cx| find.close(cx));
        self.controller.update(cx, |controller, cx| controller.set_view(WorkspaceView::History, cx));
        self.history_tab.update(cx, |history, cx| history.focus_search(window, cx));
    }

    // ---------------------------------------------------------------------------------------------------------
    // Keys

    /// A dialog is open: the lists and shortcuts behind it are out of reach (C#: `KeyboardShortcuts` is suspended).
    fn dialog_open(&self, cx: &App) -> bool {
        self.shell.read(cx).dialogs().read(cx).is_open()
    }

    fn move_selection(&mut self, step: Step, window: &Window, cx: &mut Context<Self>) {
        if self.dialog_open(cx) {
            return;
        }
        match self.tab(cx) {
            Tab::Changes => self.changes_tab.update(cx, |changes, cx| changes.move_selection(step, cx)),
            Tab::History => self.history_tab.update(cx, |history, cx| {
                if history.files_focused(window, cx) {
                    history.move_file_selection(step, cx);
                } else {
                    history.move_selection(step, cx);
                }
            }),
        }
    }

    /// Shift+Down and Shift+Up grow the commit selection of History's list (C#: the list's own extend-selection keys).
    /// Anywhere else the key goes on to the key-down handlers (GPUI dispatches bindings first and falls through only
    /// when the action propagates): the Changes lists extend their own selection there.
    fn extend_selection(&mut self, step: Step, window: &Window, cx: &mut Context<Self>) {
        if self.dialog_open(cx)
            || self.tab(cx) != Tab::History
            || !self.focus.contains_focused(window, cx)
            || self.history_tab.read(cx).files_focused(window, cx)
        {
            cx.propagate();
            return;
        }
        self.history_tab.update(cx, |history, cx| history.extend_selection(step, cx));
    }

    /// Only for the list that has the keyboard: the comparison and a text box have these keys for themselves.
    fn on_jump_to_row(&mut self, jump: &JumpToRow, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.tab(cx);
        let files = tab == Tab::History && self.history_tab.read(cx).files_focused(window, cx);
        if self.dialog_open(cx) || !(files || self.focus.is_focused(window)) {
            cx.propagate();
        } else if !jump.extend {
            self.move_selection(jump.step, window, cx);
        } else if tab == Tab::History {
            self.extend_selection(jump.step, window, cx);
        } else if !self.changes_tab.read(cx).lists_covered(cx) {
            self.changes_tab.update(cx, |changes, cx| changes.extend_selection(jump.step, cx));
        }
    }

    fn on_extend_next(&mut self, _: &ExtendNextRow, window: &mut Window, cx: &mut Context<Self>) {
        self.extend_selection(Step::Rows(1), window, cx);
    }

    fn on_extend_prev(&mut self, _: &ExtendPrevRow, window: &mut Window, cx: &mut Context<Self>) {
        self.extend_selection(Step::Rows(-1), window, cx);
    }

    /// Down in History's search box moves into the results (C#: `OnSearchKeyDown`: the selected row, or the first,
    /// takes focus; the selection does not change); Up there does nothing. True when the key was the search box's.
    fn search_box_arrow(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.dialog_open(cx) || self.tab(cx) != Tab::History {
            return false;
        }
        let history = self.history_tab.read(cx);
        if history.find_field_focused(window, cx) {
            if down {
                self.history_tab.update(cx, |history, cx| history.enter_find_list(window, cx));
            }
            return true;
        }
        if !history.search_focused(window, cx) {
            return false;
        }
        if down && history.has_commits(cx) {
            window.focus(&self.focus, cx);
        }
        true
    }

    fn on_next_row(&mut self, _: &SelectNextRow, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_box_arrow(true, window, cx) {
            return;
        }
        if self.diff_keeps_arrows(window, cx) {
            cx.propagate();
            return;
        }
        self.move_selection(Step::Rows(1), window, cx);
    }

    fn on_prev_row(&mut self, _: &SelectPrevRow, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_box_arrow(false, window, cx) {
            return;
        }
        if self.diff_keeps_arrows(window, cx) {
            cx.propagate();
            return;
        }
        self.move_selection(Step::Rows(-1), window, cx);
    }

    /// The diff has the keyboard and a line picked from it (line staging): Up and Down move that line, not the list.
    fn diff_keeps_arrows(&self, window: &Window, cx: &App) -> bool {
        self.comparison_scope.contains_focused(window, cx) && self.active_pane(cx).read(cx).keeps_arrows(cx)
    }

    /// The menu key and Shift+F10: the context menu of the shown list's selected row while the lists have the
    /// keyboard. Anywhere else the key goes on (a text box, a button: nothing to open).
    fn on_show_context_menu(&mut self, _: &ShowContextMenu, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open(cx) {
            cx.propagate();
            return;
        }
        // The diff has the keyboard: its own menu (Copy, Select all).
        if self.comparison_scope.contains_focused(window, cx) && !self.shows_submodule_detail(cx) {
            let pane = self.active_pane(cx);
            if pane.update(cx, |pane, cx| pane.open_context_menu_by_key(window, cx)) {
                return;
            }
        }
        // History's changed files have their own menu.
        if self.tab(cx) == Tab::History && self.history_tab.read(cx).files_focused(window, cx) {
            if !self.history_tab.update(cx, |history, cx| history.open_file_menu(window, cx)) {
                cx.propagate();
            }
            return;
        }
        if !self.focus.is_focused(window) {
            cx.propagate();
            return;
        }
        let opened = match self.tab(cx) {
            Tab::Changes => self.changes_tab.update(cx, |changes, cx| changes.open_context_menu(window, cx)),
            Tab::History => self.history_tab.update(cx, |history, cx| history.open_context_menu(window, cx)),
        };
        if !opened {
            cx.propagate();
        }
    }

    /// Tab and Shift+Tab: the window's next and previous tab stop (a dialog's own bindings win while one is open).
    fn on_next_tab_stop(&mut self, _: &NextTabStop, window: &mut Window, cx: &mut Context<Self>) {
        // (a bound key: the window's key listener does not see it, and start-up focus must not take focus back)
        self.initial_focus_pending = false;
        self.step_tab_stop(true, window, cx);
        tab_moved_focus(window, cx);
    }

    fn on_previous_tab_stop(&mut self, _: &PreviousTabStop, window: &mut Window, cx: &mut Context<Self>) {
        self.initial_focus_pending = false;
        self.step_tab_stop(false, window, cx);
        tab_moved_focus(window, cx);
    }

    /// The lists of the sidebar have one focus, which the window paints before everything in the column, so in paint
    /// order Tab would reach them before the tabs. In History and in the stash and Submodules panes they stand under a
    /// control of the column (`list_anchor`), and Tab takes them there.
    fn step_tab_stop(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let anchor = match self.tab(cx) {
            _ if self.dialog_open(cx) || self.shell.read(cx).show_welcome(cx) => None,
            Tab::Changes => self.changes_tab.read(cx).list_anchor(cx),
            Tab::History => Some(self.history_tab.read(cx).list_anchor(cx)),
        };
        let list = self.focus.clone();
        // One stop on, passing over the lists' place in paint order.
        let step = |forward: bool, window: &mut Window, cx: &mut Context<Self>| {
            for _ in 0..2 {
                if forward {
                    window.focus_next(cx);
                } else {
                    window.focus_prev(cx);
                }
                if anchor.is_none() || !list.is_focused(window) {
                    break;
                }
            }
            window.focused(cx)
        };
        let (Some(anchor), Some(current)) = (anchor.as_ref(), window.focused(cx)) else {
            step(forward, window, cx);
            return;
        };
        // What follows the anchor in paint order: the lists come between the two.
        window.focus(anchor, cx);
        let after = step(true, window, cx);
        if current == list {
            if let (false, Some(after)) = (forward, after) {
                // Back from the lists: the stop before `after`, which is the anchor unless it is disabled.
                window.focus(&after, cx);
                step(false, window, cx);
            }
            return;
        }
        window.focus(&current, cx);
        let passed = if forward { step(true, window, cx) == after } else { after.as_ref() == Some(&current) };
        if passed {
            window.focus(&list, cx);
        } else if !forward {
            step(false, window, cx);
        }
    }

    /// Unhandled keys reach the command registry (C#: `KeyboardShortcuts`). Not a `cx.listener`: the handlers of the
    /// window's own commands (F6, search, the flyouts) update the window, which a listener holds while it runs.
    fn on_key_down(this: &Entity<Self>, event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
        let (commands, dialog) = {
            let this = this.read(cx);
            (this.commands.clone(), this.dialog_open(cx).then(|| this.dialog_host.read(cx).surface().clone()))
        };
        // Alt plus a letter: the access key of a button or check box in the scope the keyboard is in (inside the open
        // dialog, or the window).
        if AccessKeys::activate(&event.keystroke, dialog.as_ref(), window, cx) {
            cx.stop_propagation();
            return;
        }
        if dialog.is_some() {
            return;
        }
        // Escape dismisses the sync button's commits card (it is not on the focus path).
        let title_bar = this.read(cx).title_bar.clone();
        if event.keystroke.key == "escape"
            && !event.keystroke.modifiers.modified()
            && title_bar.update(cx, |title_bar, cx| title_bar.dismiss_card(cx))
        {
            cx.stop_propagation();
            return;
        }
        // Esc, Backspace, Alt+Left and Enter in the stash pane and the Submodules list (agent C).
        let changes_tab = this.read(cx).changes_tab.clone();
        if this.read(cx).tab(cx) == Tab::Changes && changes_tab.update(cx, |tab, cx| tab.handle_key(event, cx)) {
            cx.stop_propagation();
            return;
        }
        // Esc, Backspace and Alt+Left on the page "Compare branches".
        let history_tab = this.read(cx).history_tab.clone();
        if this.read(cx).tab(cx) == Tab::History && history_tab.update(cx, |tab, cx| tab.handle_key(event, window, cx))
        {
            cx.stop_propagation();
            return;
        }
        // The Changes lists' own keys (Shift+arrows, Ctrl+A, Space, Enter) while the lists hold the focus.
        let (focused, tab) = {
            let this = this.read(cx);
            (this.focus.is_focused(window), this.tab(cx))
        };
        if tab == Tab::Changes
            && focused
            && changes_tab.update(cx, |changes, cx| changes.on_key(&event.keystroke, window, cx))
        {
            cx.stop_propagation();
            return;
        }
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

    /// The comparison pane of "Compare branches".
    pub fn compare_comparison(&self) -> Option<&Entity<ComparisonPane>> {
        Some(&self.compare_comparison)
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
            && self.controller.read(cx).compare().read(cx).is_idle()
            && self.controller.read(cx).find().read(cx).is_idle()
            && !self.title.read(cx).is_reading()
    }

    /// Window bounds of the clickable things (see `views::probe`).
    pub fn bounds(&self, cx: &mut App) -> UiBounds {
        UiBounds::of(cx)
    }

    // ---------------------------------------------------------------------------------------------------------
    // Layout

    /// What the sidebar's focus holder is called while the keyboard is in its lists (C#: the focused list's name).
    fn sidebar_name(&self, tab: Tab, cx: &App) -> &'static str {
        match tab {
            Tab::History if self.controller.read(cx).compare().read(cx).is_open() => {
                match self.controller.read(cx).compare().read(cx).shows_commits() {
                    true => "Commits only on one branch",
                    false => "Changed files",
                }
            }
            Tab::History if self.history_tab.read(cx).finding(cx) => "Matching lines",
            Tab::History => "Commits",
            Tab::Changes => match self.controller.read(cx).stashes().read(cx).page() {
                StashPage::List => "Stashes",
                StashPage::Detail => "Files in this stash",
                StashPage::None if self.controller.read(cx).submodule_list().read(cx).is_open() => "Submodules",
                StashPage::None => "Changes",
            },
        }
    }

    /// The body under the chrome: the sidebar (tab strip over the shown tab), the seam with its splitter, the comparison
    /// column; or the welcome view over all of it while nothing is open.
    fn render_body(
        &self,
        tab: Tab,
        palette: &Palette,
        radius: gpui::Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        if self.shell.read(cx).show_welcome(cx) {
            return div().flex_1().min_h(px(0.)).w_full().child(self.welcome.clone()).into_any_element();
        }
        let controller = self.controller.read(cx);
        let has_session = controller.has_session();
        let changes_count = controller.session().map(|session| session.status.changes.len());
        // C#: `MainWindow.ShowComparison`: a submodule's detail, or the comparison the user sees.
        let pane = has_session.then(|| match self.shows_submodule_detail(cx) {
            true => self.submodule_detail.clone().into_any_element(),
            false if self.shows_find_placeholder(cx) => self.find_column(palette, cx),
            false => self.active_pane(cx).into_any_element(),
        });
        let shown = match tab {
            Tab::Changes => area(&self.changes_tab, ChangesTab::area_style()).into_any_element(),
            Tab::History => area(&self.history_tab, HistoryTab::area_style()).into_any_element(),
        };
        let width = self.sidebar.read(cx).width();
        let sidebar_name = self.sidebar_name(tab, cx);
        div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .flex()
            .flex_row()
            // The splitter's drag: the seam follows the pointer wherever it goes while the button is down.
            .on_drag_move(cx.listener(|this, event: &gpui::DragMoveEvent<SplitterDrag>, _, cx| {
                let x = f32::from(event.event.position.x);
                this.sidebar.update(cx, |sidebar, cx| sidebar.drag_to(x, cx));
            }))
            .child(
                div()
                    .id("sidebar")
                    // The element that holds the lists' focus needs a role, or the selected row's active descendant
                    // (the list's own convention, `aria_active_descendant`) has no focused ancestor to replace.
                    .a11y(A11y::group(sidebar_name))
                    .track_focus(&self.focus)
                    .w(px(width))
                    .flex_none()
                    .h_full()
                    .flex()
                    .flex_col()
                    // Its background reaches the window's bottom-left corner, which the root rounds.
                    .rounded_bl(radius)
                    .bg(palette.panel_bg)
                    .child(SidebarTabs {
                        current: tab,
                        changes_count,
                        focus: self.tabs_focus.clone(),
                        refresh: self.refresh_focus.clone(),
                        find: self.find_focus.clone(),
                    })
                    .child(shown),
            )
            .child(splitter::seam(palette))
            .child(
                div()
                    .id("comparison")
                    .track_focus(&self.comparison_scope)
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    // Its background reaches the window's bottom-right corner, which the root rounds.
                    .rounded_br(radius)
                    .bg(palette.surface_bg)
                    .children(pane.map(|pane| div().size_full().child(pane))),
            )
            .child(self.splitter.clone())
            .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.tab(cx);
        AccessKeys::begin_frame(cx);
        if self.initial_focus_pending && self.shell.read(cx).show_welcome(cx) {
            // Not now: focus changes are not made while the frame is built.
            cx.defer_in(window, |this, window, cx| this.place_initial_focus(window, cx));
        }
        // The probes of the cached areas this frame shows stay; everything else is drawn again (views::probe).
        let shown_tab = match tab {
            Tab::Changes => self.changes_tab.entity_id(),
            Tab::History => self.history_tab.entity_id(),
        };
        UiBounds::of(cx).begin_frame(&[self.status_bar.entity_id(), shown_tab]);
        self.collect_milestones(cx);
        let palette = *Palette::get(cx);
        let chrome = Chrome::current();
        let radius = chrome.corner_radius(window);
        let drag = self.title_bar.read(cx).drag.clone();
        div()
            .id("workspace")
            .key_context("SgWorkspace")
            .on_action(cx.listener(Self::on_next_row))
            .on_action(cx.listener(Self::on_prev_row))
            .on_action(cx.listener(Self::on_extend_next))
            .on_action(cx.listener(Self::on_jump_to_row))
            .on_action(cx.listener(Self::on_extend_prev))
            .on_action(cx.listener(Self::on_show_context_menu))
            // The access keys show while Alt is held.
            .on_modifiers_changed(cx.listener(|this, event: &gpui::ModifiersChangedEvent, _, cx| {
                if std::mem::replace(&mut this.alt_down, event.modifiers.alt) != event.modifiers.alt {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(Self::on_next_tab_stop))
            .on_action(cx.listener(Self::on_previous_tab_stop))
            .on_key_down({
                let this = cx.entity();
                move |event, window, cx| Self::on_key_down(&this, event, window, cx)
            })
            .capture_any_mouse_down(cx.listener(|this, _, window, _| {
                this.initial_focus_pending = false;
                sgd_workspace::latency::draw_soon(window)
            }))
            .capture_any_mouse_up(|_, window, _| sgd_workspace::latency::draw_soon(window))
            .capture_key_down(cx.listener(|this, _, window, _| {
                this.initial_focus_pending = false;
                sgd_workspace::latency::draw_soon(window)
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            // The window's own rounded corners on Linux, over the transparent window the app opens with, where a
            // compositor would otherwise draw a frame — and its title bar.
            .rounded(radius)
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
                    // The band covers the root's own rounded background at the top, so it rounds with it.
                    .rounded_t(radius)
                    // Windows hit-tests the entire band on each frame. Keep the region outside the
                    // cached status view, whose native hit areas GPUI would lose on reuse. Controls
                    // occlude the band, leaving the path and both rows' free space draggable.
                    .when(!chrome.moves_by_hand(), |band| band.window_control_area(gpui::WindowControlArea::Drag))
                    // Linux and macOS track motion across both rows, including selector drags.
                    .when(chrome.moves_by_hand(), |band| {
                        band.child(drag.watch()).on_mouse_down(gpui::MouseButton::Left, move |event, window, _| {
                            drag.pressed(chrome, event, window);
                        })
                    })
                    .bg(palette.chrome_bg)
                    .text_color(palette.chrome_text)
                    .child(div().flex_none().w_full().track_focus(&self.title_scope).child(self.title_bar.clone()))
                    .child(area(&self.status_bar, StatusBar::area_style())),
            )
            // Level 2: a stopped cherry-pick's band across the window.
            .child(div().flex_none().w_full().child(self.cherry_pick_banner.clone()))
            .child(div().flex_none().w_full().child(self.merge_banner.clone()))
            .child(div().flex_none().w_full().child(self.interrupted_merge_banner.clone()))
            .child(div().flex_none().w_full().child(self.stopped_switch_banner.clone()))
            // Level 3: sidebar, seam, comparison.
            .child(self.render_body(tab, &palette, radius, cx))
            .children(crate::views::title_bar::app_icon(&palette, cx))
            .children(crate::views::title_bar::chrome::resize_edges(chrome, window))
            .when(radius > px(0.), |d| {
                d.child(div().absolute().inset_0().rounded(radius).border_1().border_color(palette.chrome_line))
            })
            .child(self.dialog_host.clone())
            .child(self.frame_marker(cx))
    }
}

#[cfg(any(test, feature = "selfcheck"))]
impl Workspace {
    /// Where focus is, for the view tests (what C#'s self-checks read from `FocusManager`).
    pub(crate) fn focus_in(&self, place: FocusPlace, window: &Window, cx: &App) -> bool {
        match place {
            FocusPlace::Title => self.title_scope.contains_focused(window, cx),
            FocusPlace::Sidebar => self.focus.contains_focused(window, cx),
            FocusPlace::Comparison => self.comparison_scope.contains_focused(window, cx),
            FocusPlace::Welcome => self.welcome.read(cx).tab_stops(cx).iter().any(|handle| handle.is_focused(window)),
            FocusPlace::Dialog => self.dialog_host.read(cx).surface().contains_focused(window, cx),
        }
    }

    /// How many commits of History's list are selected.
    pub(crate) fn history_selected_count(&self, cx: &App) -> usize {
        self.history.read(cx).selected_in_list_order().len()
    }

    pub(crate) fn tabs_focus(&self) -> &FocusHandle {
        &self.tabs_focus
    }

    pub(crate) fn splitter(&self) -> &Entity<Splitter> {
        &self.splitter
    }

    pub(crate) fn sidebar_width(&self, cx: &App) -> f32 {
        self.sidebar.read(cx).width()
    }
}

/// The places the view tests ask about focus.
#[cfg(any(test, feature = "selfcheck"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FocusPlace {
    Title,
    Sidebar,
    Comparison,
    Welcome,
    Dialog,
}

#[cfg(any(test, feature = "selfcheck"))]
#[path = "workspace_tests.rs"]
mod tests;

/// Why the file of the shown comparison has no blame; None when it has one.
fn blame_refusal(controller: &Entity<WorkspaceController>, cx: &App) -> Option<&'static str> {
    let workflow = controller.read(cx).active_comparison(cx);
    let workflow = workflow.read(cx);
    blame_state::refusal(workflow.request(), workflow.current_document().map(|document| document.as_ref()))
}

/// Selects commit `id` in History, and the file `path` in it.
fn show_in_history(controller: &Entity<WorkspaceController>, id: &str, path: &str, cx: &mut App) {
    let (compare, find, history) = {
        let controller = controller.read(cx);
        (controller.compare().clone(), controller.find().clone(), controller.history().clone())
    };
    // (the pages "Compare branches" and "Find in files" would cover the rows)
    compare.update(cx, |compare, cx| compare.close(cx));
    find.update(cx, |find, cx| find.close(cx));
    if controller.read(cx).view() != WorkspaceView::History {
        controller.update(cx, |controller, cx| controller.set_view(WorkspaceView::History, cx));
    }
    history.update(cx, |history, cx| history.show_commit(id, path, cx));
}
