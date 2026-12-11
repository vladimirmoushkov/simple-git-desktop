//! Port of `Shell/ShellViewModel.cs`: the root view model of the main window, the composition root.
//!
//! It creates the operation tracker, the command registry (every registration the shell knows), the workspace
//! controller with its workflows, the title bar and the status row, and attaches the command handlers whose work
//! exists. The window is a thin host over it: views read these entities and bind to the commands.
//!
//! Seams (C# members not ported yet; each later task plugs in here):
//! - `Composer` (`ComposerViewModel`): the commit editor; `identity` below stands in for its identity chip.
//! - `StashActions` (stash, apply, delete) and the stash pane: `WorkspaceController::stashes` reads the list only.
//! - `SubmoduleActions` and `Submodules` (`SubmodulesWorkflow`).
//! - `CherryPick` (`CherryPickBanner`) and `CherryPickActions`.
//! - `Updates` (`UpdateCheck`) and `SettingsFeature` (settings, identities, remotes, authentication, speed-up).
//! - `HistoryActions` (copy message, show in terminal, undo, squash, the comparison's file commands).
//!
//! The header is ported: `dialogs()` is the `DialogService` (the window shows its current dialog), and
//! `attach_header_actions` is `Title.AttachActions` (`HeaderActions`: the repository, worktree, branch and sync
//! commands, `HeaderHooks` is the seam to the settings feature). The app does not call it until a dialog host
//! exists.
//! - `Platform.Shell` (open folder, terminal, browser): those commands stay "Not available yet".
//! - The start without a path (the first existing recent checkout) and the settings problem report.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use std::rc::Rc;

use gpui::{AppContext as _, ClipboardItem, Context, Entity, Task, WeakEntity};
use sgd_core::Identity;

use super::{StatusViewModel, TitleBarViewModel};
use crate::commands::{self, CommandHandler, CommandRegistry, changes_commands, history_commands, workspace_commands};
use crate::comparison::ComparisonService;
use crate::dialogs::DialogService;
use crate::header::{HeaderActions, HeaderHooks};
use crate::operations::OperationTracker;
use crate::platform::{FilePicker, FileWatcher, GitDiscovery, OsFamily};
use crate::settings::SettingsStore;
use crate::workflow::{
    ChangeSection, ChangesWorkflow, HistoryWorkflow, StartupRead, WorkspaceController, WorkspaceEvent, WorkspaceView,
};

/// The Changes tab's tooltip in a bare repository.
pub const BARE_HAS_NO_CHANGES: &str = "A bare repository has no working files";

/// What the shell is built from (C#: the constructor's arguments and `PlatformServices`).
pub struct ShellOptions {
    pub discovery: Arc<dyn GitDiscovery>,
    pub watcher: Option<Arc<dyn FileWatcher>>,
    /// The loaded settings (C#: `SettingsStore` plus `settingsLoaded`, loaded on a thread of its own; here the store is
    /// not `Send`, so `main` loads it on the main thread while the start-up read runs).
    pub settings: SettingsStore,
    pub comparisons: Option<Arc<ComparisonService>>,
    pub os: OsFamily,
}

/// C#: `ShellViewModel`.
pub struct ShellViewModel {
    operations: Entity<OperationTracker>,
    commands: Entity<CommandRegistry>,
    settings: Entity<SettingsStore>,
    workspace: Entity<WorkspaceController>,
    dialogs: Entity<DialogService>,
    title: Entity<TitleBarViewModel>,
    status: Entity<StatusViewModel>,
    os: OsFamily,
    starting: bool,
    /// Composer seam: the identity commits would use, read after each open and refresh.
    identity: Option<Identity>,
    identity_task: Option<Task<()>>,
    activation_refresh: Option<Task<()>>,
    was_deactivated: bool,
    _subscriptions: Vec<gpui::Subscription>,
}

impl ShellViewModel {
    pub fn new(options: ShellOptions, cx: &mut Context<Self>) -> Self {
        let ShellOptions { discovery, watcher, settings, comparisons, os } = options;
        let operations = cx.new(OperationTracker::new);
        let commands = cx.new(|_| {
            let mut registry = CommandRegistry::new(os);
            commands::register_all(&mut registry).expect("the shell's command registrations are valid");
            registry
        });
        let settings = cx.new(|_| settings);
        let workspace = {
            let (operations, settings) = (operations.clone(), settings.clone());
            cx.new(|cx| WorkspaceController::new(discovery, operations, settings, comparisons, watcher, cx))
        };
        let dialogs = cx.new(|_| DialogService::new());
        let title = {
            let (workspace, commands, operations, settings) =
                (workspace.clone(), commands.clone(), operations.clone(), settings.clone());
            cx.new(|cx| TitleBarViewModel::new(workspace, commands, operations, settings, cx))
        };
        let status = {
            let (operations, workspace) = (operations.clone(), workspace.clone());
            cx.new(|cx| StatusViewModel::new(operations, workspace, cx))
        };
        let subscriptions = vec![
            cx.observe(&operations, |this, _, cx| this.commands.update(cx, |commands, cx| commands.refresh_all(cx))),
            cx.observe(&workspace, |this, _, cx| {
                this.commands.update(cx, |commands, cx| commands.refresh_all(cx));
                cx.notify();
            }),
            cx.subscribe(&workspace, |this, _, event: &WorkspaceEvent, cx| match event {
                WorkspaceEvent::Opened => this.read_identity(true, cx),
                WorkspaceEvent::Refreshed { .. } => this.read_identity(false, cx),
                _ => {}
            }),
        ];
        let this = ShellViewModel {
            operations,
            commands,
            settings,
            workspace,
            dialogs,
            title,
            status,
            os,
            starting: true,
            identity: None,
            identity_task: None,
            activation_refresh: None,
            was_deactivated: false,
            _subscriptions: subscriptions,
        };
        this.attach_handlers(cx);
        this
    }

    pub fn operations(&self) -> &Entity<OperationTracker> {
        &self.operations
    }

    pub fn commands(&self) -> &Entity<CommandRegistry> {
        &self.commands
    }

    pub fn settings(&self) -> &Entity<SettingsStore> {
        &self.settings
    }

    pub fn workspace(&self) -> &Entity<WorkspaceController> {
        &self.workspace
    }

    pub fn title(&self) -> &Entity<TitleBarViewModel> {
        &self.title
    }

    /// The dialogs the shell shows (C#: `Dialogs`).
    pub fn dialogs(&self) -> &Entity<DialogService> {
        &self.dialogs
    }

    /// Connects the header's command handlers (repository registry, worktrees, branches, sync): C#
    /// `Title.AttachActions(dialogs, platform, settings)`. `files` is `PlatformServices.Files`; `hooks` reaches the
    /// settings feature (`NoHeaderHooks` until it is ported).
    pub fn attach_header_actions(
        &self,
        files: Rc<dyn FilePicker>,
        hooks: Rc<dyn HeaderHooks>,
        cx: &mut Context<Self>,
    ) -> Entity<HeaderActions> {
        let (dialogs, os) = (self.dialogs.clone(), self.os);
        self.title.update(cx, |title, cx| title.attach_actions(dialogs, files, hooks, os, cx))
    }

    pub fn status(&self) -> &Entity<StatusViewModel> {
        &self.status
    }

    pub fn changes(&self, cx: &gpui::App) -> Entity<ChangesWorkflow> {
        self.workspace.read(cx).changes().clone()
    }

    pub fn history(&self, cx: &gpui::App) -> Entity<HistoryWorkflow> {
        self.workspace.read(cx).history().clone()
    }

    /// Composer seam: the identity the next commit would use.
    pub fn identity(&self) -> Option<&Identity> {
        self.identity.as_ref()
    }

    /// Nothing is open and nothing is opening: the welcome state replaces the sidebar and comparison.
    pub fn show_welcome(&self, cx: &gpui::App) -> bool {
        let workspace = self.workspace.read(cx);
        !self.starting && !workspace.has_session() && !workspace.is_opening()
    }

    pub fn show_workspace(&self, cx: &gpui::App) -> bool {
        self.workspace.read(cx).has_session()
    }

    /// The first open adopts the read `main` started (C#: `WorkspaceController.UseStartupRead` before `Prepare`).
    pub fn use_startup_read(&mut self, startup: Arc<StartupRead>, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| {
            workspace.use_startup_read(startup);
            workspace.prepare(cx);
        });
    }

    /// Opens `path`, or shows the welcome state (C#: `Start`; the recent-checkout fallback is a seam).
    pub fn start(&mut self, path: Option<&Path>, cx: &mut Context<Self>) {
        if let Some(path) = path {
            self.workspace.update(cx, |workspace, cx| workspace.open(path, cx));
        } else {
            self.workspace.update(cx, |workspace, cx| workspace.prepare(cx));
        }
        self.starting = false;
        cx.notify();
    }

    /// The window lost activation: the next activation refreshes (R32's focus refresh).
    pub fn window_deactivated(&mut self) {
        self.was_deactivated = true;
    }

    /// The window was activated again: after 500 ms (so a quick Alt+Tab does not read twice) the open checkout is
    /// re-read as background work, unless the watcher and the stamps show nothing changed (`refresh_if_changed`).
    pub fn window_activated(&mut self, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.was_deactivated) {
            return;
        }
        self.activation_refresh = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            this.update(cx, |this, cx| {
                let writing = this.operations.read(cx).is_writing();
                let workspace = this.workspace.read(cx);
                if !writing && workspace.has_session() && !workspace.is_opening() {
                    this.workspace.update(cx, |workspace, cx| workspace.refresh_if_changed(cx));
                }
            })
            .ok();
        }));
    }

    /// Composer seam: the commit identity (C#: the composer reads it with the status).
    fn read_identity(&mut self, opened: bool, cx: &mut Context<Self>) {
        let Some(session) = self.workspace.read(cx).session().cloned() else { return };
        if opened && self.identity.take().is_some() {
            cx.notify();
        }
        let (git, location) = (session.git.clone(), session.location.clone());
        let read = cx.background_spawn(async move { git.identity(&location) });
        self.identity_task = Some(cx.spawn(async move |this, cx| {
            let identity = read.await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| match identity {
                Ok(identity) if identity != this.identity => {
                    this.identity = identity;
                    cx.notify();
                }
                Ok(_) => {}
                Err(error) => log::warn!("reading the identity failed: {error:#}"),
            })
            .ok();
        }));
    }

    /// C#: `AttachHandlers` (the handlers whose work is ported; views set the view-level ones: panes, search focus,
    /// the comparison's previous and next change, the selectors).
    fn attach_handlers(&self, cx: &mut Context<Self>) {
        let workspace = self.workspace.downgrade();
        let operations = self.operations.downgrade();
        let history = self.workspace.read(cx).history().downgrade();
        let changes = self.workspace.read(cx).changes().downgrade();
        let read_workspace =
            |workspace: &WeakEntity<WorkspaceController>, cx: &gpui::App, f: &dyn Fn(&WorkspaceController) -> bool| {
                workspace.upgrade().is_some_and(|workspace| f(workspace.read(cx)))
            };
        let is_bare = {
            let workspace = workspace.clone();
            move |cx: &gpui::App| {
                read_workspace(&workspace, cx, &|workspace| {
                    workspace.session().is_some_and(|session| session.location.is_bare)
                })
            }
        };
        let mut handlers: Vec<(&str, CommandHandler)> = Vec::new();

        {
            let (run, when) = (workspace.clone(), workspace.clone());
            handlers.push((
                workspace_commands::REFRESH,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |workspace, cx| workspace.refresh(false, cx)).ok();
                })
                .when(move |cx| !read_workspace(&when, cx, &|workspace| workspace.is_opening())),
            ));
        }
        {
            let run = workspace.clone();
            let (bare, reason) = (is_bare.clone(), is_bare.clone());
            handlers.push((
                workspace_commands::SHOW_CHANGES,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |workspace, cx| workspace.set_view(WorkspaceView::Changes, cx)).ok();
                })
                .when(move |cx| !bare(cx))
                .disabled_reason(move |cx| reason(cx).then(|| BARE_HAS_NO_CHANGES.to_string())),
            ));
        }
        {
            let run = workspace.clone();
            handlers.push((
                workspace_commands::SHOW_HISTORY,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |workspace, cx| workspace.set_view(WorkspaceView::History, cx)).ok();
                }),
            ));
        }
        {
            let run = workspace.clone();
            handlers.push((
                workspace_commands::CHECK_GIT,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |workspace, cx| workspace.prepare(cx)).ok();
                }),
            ));
        }
        {
            let (run, when) = (operations.clone(), operations.clone());
            handlers.push((
                workspace_commands::CANCEL_OPERATION,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |tracker, cx| tracker.cancel(cx)).ok();
                })
                .when(move |cx| {
                    when.upgrade().is_some_and(|tracker| tracker.read(cx).current().is_some_and(|op| op.can_cancel()))
                })
                .disabled_reason(|_| Some("Nothing to cancel".to_string())),
            ));
        }
        {
            let (run, when) = (operations.clone(), operations.clone());
            handlers.push((
                workspace_commands::DISMISS_ERROR,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |tracker, cx| tracker.dismiss_error(cx)).ok();
                })
                .when(move |cx| when.upgrade().is_some_and(|tracker| tracker.read(cx).has_error())),
            ));
        }

        // History (C#: `HistoryActions.Attach`, the read side).
        let history_when = |history: &WeakEntity<HistoryWorkflow>, f: fn(&HistoryWorkflow) -> bool| {
            let history = history.clone();
            move |cx: &gpui::App| history.upgrade().is_some_and(|history| f(history.read(cx)))
        };
        let history_run = |history: &WeakEntity<HistoryWorkflow>,
                           f: fn(&mut HistoryWorkflow, &mut Context<HistoryWorkflow>)| {
            let history = history.clone();
            move |_: &mut gpui::Window, cx: &mut gpui::App| {
                history.update(cx, f).ok();
            }
        };
        handlers.push((
            history_commands::NEWER_COMMITS,
            CommandHandler::new(history_run(&history, |history, cx| history.newer_page(cx)))
                .when(history_when(&history, HistoryWorkflow::can_go_newer)),
        ));
        handlers.push((
            history_commands::OLDER_COMMITS,
            CommandHandler::new(history_run(&history, |history, cx| history.older_page(cx)))
                .when(history_when(&history, HistoryWorkflow::can_go_older)),
        ));
        handlers.push((
            history_commands::CLEAR_SEARCH,
            CommandHandler::new(history_run(&history, |history, cx| history.clear_search(cx)))
                .when(history_when(&history, |history| history.has_search_text() || history.is_search_active())),
        ));
        {
            let read = history.clone();
            handlers.push((
                history_commands::COPY_COMMIT_ID,
                CommandHandler::new(move |_, cx| {
                    let Some(history) = read.upgrade() else { return };
                    let ids: Vec<String> =
                        history.read(cx).selected_in_list_order().iter().map(|item| item.commit.id.clone()).collect();
                    if !ids.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(ids.join("\n")));
                    }
                })
                .when(history_when(&history, |history| history.selection_count() > 0)),
            ));
        }
        {
            let read = history.clone();
            handlers.push((
                history_commands::COPY_SHOWN_COMMIT_ID,
                CommandHandler::new(move |_, cx| {
                    let Some(history) = read.upgrade() else { return };
                    if let Some(commit) = history.read(cx).selected_commit() {
                        cx.write_to_clipboard(ClipboardItem::new_string(commit.commit.id.clone()));
                    }
                })
                .when(history_when(&history, |history| history.selected_commit().is_some())),
            ));
        }

        // The Changes selection (the section of the current selection; the section menus pass theirs in C#).
        let changes_run =
            |changes: &WeakEntity<ChangesWorkflow>,
             f: fn(&mut ChangesWorkflow, ChangeSection, &mut Context<ChangesWorkflow>)| {
                let changes = changes.clone();
                move |_: &mut gpui::Window, cx: &mut gpui::App| {
                    changes
                        .update(cx, |changes, cx| {
                            let section = changes.selection().section();
                            f(changes, section, cx)
                        })
                        .ok();
                }
            };
        handlers.push((
            changes_commands::SELECT_ALL,
            CommandHandler::new(changes_run(&changes, |changes, section, cx| changes.select_all(section, cx))),
        ));
        handlers.push((
            changes_commands::INVERT_SELECTION,
            CommandHandler::new(changes_run(&changes, |changes, section, cx| changes.invert_selection(section, cx))),
        ));
        handlers.push((
            changes_commands::CLEAR_SELECTION,
            CommandHandler::new(changes_run(&changes, |changes, section, cx| changes.clear_selection(section, cx))),
        ));

        let has_workspace = {
            let workspace = workspace.clone();
            move |cx: &gpui::App| workspace.upgrade().is_some_and(|workspace| workspace.read(cx).has_session())
        };
        let is_writing = {
            let operations = operations.clone();
            move |cx: &gpui::App| operations.upgrade().is_some_and(|tracker| tracker.read(cx).is_writing())
        };
        self.commands.update(cx, |commands, cx| {
            for (id, handler) in handlers {
                commands.set_handler(id, handler, cx);
            }
            commands.set_context(has_workspace, is_writing, cx);
        });
    }

    /// Full path of the file in the visible comparison (C#: `ActiveFilePath`).
    pub fn active_file_path(&self, cx: &gpui::App) -> Option<std::path::PathBuf> {
        let workspace = self.workspace.read(cx);
        if !workspace.has_session() {
            return None;
        }
        let comparison = workspace.active_comparison(cx);
        let request = comparison.read(cx).request()?;
        Some(request.directory.join(&request.path))
    }
}
