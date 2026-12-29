//! Port of `Shell/ShellViewModel.cs`: the root view model of the main window, the composition root.
//!
//! It creates the operation tracker, the command registry (every registration the shell knows), the workspace
//! controller with its workflows, the title bar and the status row, and attaches the command handlers whose work
//! exists. The window is a thin host over it: views read these entities and bind to the commands.
//!
//! The header is ported: `dialogs()` is the `DialogService` (the window shows its current dialog), and
//! `attach_header_actions` is `Title.AttachActions` (`HeaderActions`: the repository, worktree, branch and sync
//! commands; `HeaderHooks` is the seam to the settings feature). History's actions, cherry-pick (banner and actions)
//! are ported too.
//!
//! The settings feature and the update check are `attach_settings` (they need the platform services, which
//! `ShellOptions` does not carry): it creates `UpdateCheck` (`updates()`) and `SettingsFeature`
//! (`settings_feature()`), registers the settings commands' handlers, and attaches the header actions with the
//! feature as their `HeaderHooks`. `start` then makes the one-time speed-up offer and the update check's start.
//! `ShellOptions::clock` is the C# `TimeProvider`: the workspace controller holds it for every timed wait.
//!
//! `attach_settings` also hands the platform's launcher, clipboard, editor and file picker to the handlers that need
//! them; without it (a test of the view models alone) the clipboard is GPUI's and the launches are off.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use std::rc::Rc;

use futures::StreamExt as _;
use gpui::{AppContext as _, Context, Entity, Task, WeakEntity};
use sgd_core::Identity;

use super::{ComposerEvent, ComposerViewModel, StatusViewModel, TitleBarEvent, TitleBarViewModel};
use crate::commands::{self, CommandFailed, CommandHandler, CommandRegistry, repository_commands, workspace_commands};
use crate::comparison::ComparisonService;
use crate::dialogs::DialogService;
use crate::header::{HeaderActions, HeaderHooks};
use crate::operations::{Beside, OperationError, OperationTracker};
use crate::platform::{
    FilePicker, FileWatcher, OsFamily, PlatformServices, ShellLaunchError, ShellLauncher, ToolDiscovery,
};
use crate::settings::{ReleaseVersion, SettingsFeature, SettingsParts, SettingsProblem, SettingsStore, UpdateCheck};
use crate::threading::Clock;
use crate::workflow::{
    ChangesActions, ChangesWorkflow, CherryPickActions, CherryPickBanner, CherryPickEvent, HistoryActions,
    HistoryPlatform, HistoryWorkflow, InterruptedMergeBanner, MergeActions, StartupRead, StashActions,
    StoppedSwitchBanner, SubmoduleActions, WorkspaceController, WorkspaceView,
};

/// The Changes tab's tooltip in a bare repository.
pub const BARE_HAS_NO_CHANGES: &str = "A bare repository has no working files";

/// A launch that runs on a worker with the platform's launcher.
type LaunchWork = Box<dyn FnOnce(&dyn ShellLauncher) -> Result<(), ShellLaunchError> + Send>;

/// What the shell is built from (C#: the constructor's arguments and `PlatformServices`).
pub struct ShellOptions {
    /// The Git of the workspace: the built-in engine (`Git::native`) in the app. Nothing looks for an executable.
    pub git: sgd_core::Git,
    pub watcher: Option<Arc<dyn FileWatcher>>,
    /// The loaded settings (C#: `SettingsStore` plus `settingsLoaded`, loaded on a thread of its own; here the store is
    /// not `Send`, so `main` loads it on the main thread while the start-up read runs).
    pub settings: SettingsStore,
    pub comparisons: Option<Arc<ComparisonService>>,
    pub os: OsFamily,
    /// Times the app's waits: `SystemClock` in the app, a `ManualClock` in tests (a real timer thread would wake
    /// GPUI's test scheduler from outside). C#: `TimeProvider`.
    pub clock: Arc<dyn Clock>,
}

/// What `attach_settings` needs besides the shell's own parts (C#: `PlatformServices`, the `UpdateCheck` constructor's
/// arguments and `ToolDiscovery`).
pub struct SettingsOptions {
    pub platform: PlatformServices,
    pub discovery: Arc<ToolDiscovery>,
    /// The version of this process (`None` when it cannot be read: no update is offered then).
    pub running: Option<ReleaseVersion>,
    /// `PackagedApp::is_packaged()`: the Store edition never checks for updates.
    pub packaged: bool,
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
    composer: Entity<ComposerViewModel>,
    changes_actions: Entity<ChangesActions>,
    stash_actions: Entity<StashActions>,
    submodule_actions: Entity<SubmoduleActions>,
    updates: Option<Entity<UpdateCheck>>,
    settings_feature: Option<Rc<SettingsFeature>>,
    cherry_pick: Entity<CherryPickBanner>,
    history_actions: Entity<HistoryActions>,
    cherry_pick_actions: Entity<CherryPickActions>,
    merge_actions: Entity<MergeActions>,
    interrupted_merge: Entity<InterruptedMergeBanner>,
    stopped_switch: Entity<StoppedSwitchBanner>,
    starting: bool,
    activation_refresh: Option<Task<()>>,
    was_deactivated: bool,
    _subscriptions: Vec<gpui::Subscription>,
}

impl ShellViewModel {
    pub fn new(options: ShellOptions, cx: &mut Context<Self>) -> Self {
        let ShellOptions { git, watcher, settings, comparisons, os, clock } = options;
        let operations = cx.new(OperationTracker::new);
        let commands = cx.new(|_| {
            let mut registry = CommandRegistry::new(os);
            commands::register_all(&mut registry).expect("the shell's command registrations are valid");
            registry
        });
        let settings = cx.new(|_| settings);
        let workspace = {
            let (operations, settings) = (operations.clone(), settings.clone());
            cx.new(|cx| WorkspaceController::new(git, operations, settings, comparisons, watcher, clock, cx))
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
        let composer = {
            let (workspace, settings, operations) = (workspace.clone(), settings.clone(), operations.clone());
            cx.new(|cx| ComposerViewModel::new(workspace, settings, operations, cx))
        };
        // The banner of a stopped cherry-pick; the composer steps aside while Continue owns the commit.
        let cherry_pick = {
            let workspace = workspace.clone();
            cx.new(|cx| CherryPickBanner::new(workspace, cx))
        };
        let changes_actions = {
            let (workspace, operations, composer, commands, dialogs) =
                (workspace.clone(), operations.clone(), composer.clone(), commands.clone(), dialogs.clone());
            cx.new(|cx| ChangesActions::new(workspace, operations, composer, commands, dialogs, cx))
        };
        let stash_actions = {
            let (workspace, operations, commands, dialogs) =
                (workspace.clone(), operations.clone(), commands.clone(), dialogs.clone());
            let title = title.downgrade();
            cx.new(|cx| StashActions::new(workspace, operations, commands, dialogs, title, cx))
        };
        let submodule_actions = {
            let (workspace, operations, changes_actions, commands, dialogs) =
                (workspace.clone(), operations.clone(), changes_actions.clone(), commands.clone(), dialogs.clone());
            let title = title.downgrade();
            cx.new(|cx| SubmoduleActions::new(workspace, operations, changes_actions, commands, dialogs, title, cx))
        };
        let history_actions = {
            let (workspace, operations, composer, changes_actions, commands, dialogs, settings) = (
                workspace.clone(),
                operations.clone(),
                composer.clone(),
                changes_actions.clone(),
                commands.clone(),
                dialogs.clone(),
                settings.clone(),
            );
            cx.new(|cx| {
                HistoryActions::new(workspace, operations, composer, changes_actions, commands, dialogs, settings, cx)
            })
        };
        let cherry_pick_actions = {
            let (workspace, operations, banner, commands, dialogs) =
                (workspace.clone(), operations.clone(), cherry_pick.clone(), commands.clone(), dialogs.clone());
            let title = title.downgrade();
            cx.new(|cx| CherryPickActions::new(workspace, operations, banner, commands, dialogs, title, cx))
        };
        let merge_actions = {
            let (workspace, operations, commands, dialogs) =
                (workspace.clone(), operations.clone(), commands.clone(), dialogs.clone());
            cx.new(|cx| MergeActions::new(workspace, operations, commands, dialogs, cx))
        };
        let interrupted_merge = {
            let (workspace, operations, dialogs, title) =
                (workspace.clone(), operations.clone(), dialogs.clone(), title.clone());
            cx.new(|cx| InterruptedMergeBanner::new(workspace, operations, dialogs, title, cx))
        };
        let stopped_switch = {
            let (workspace, operations, title) = (workspace.clone(), operations.clone(), title.clone());
            cx.new(|cx| StoppedSwitchBanner::new(workspace, operations, title, cx))
        };
        let subscriptions = vec![
            cx.subscribe(&cherry_pick, |this, banner, event: &CherryPickEvent, cx| {
                if let CherryPickEvent::ReadFailed(reason) = event {
                    let error = OperationError::from_text(reason, Some("Read the cherry-pick in progress"));
                    this.operations.update(cx, |tracker, cx| tracker.report_error(error, cx));
                }
                let owns = banner.read(cx).owns_commit();
                this.composer.update(cx, |composer, cx| composer.set_cherry_pick_owns_commit(owns, cx));
            }),
            cx.observe(&operations, |this, _, cx| this.commands.update(cx, |commands, cx| commands.refresh_all(cx))),
            cx.observe(&workspace, |this, _, cx| {
                this.commands.update(cx, |commands, cx| commands.refresh_all(cx));
                cx.notify();
            }),
            // The chip, the Commit button and the strip follow the composer.
            cx.subscribe(&composer, |_, _, _: &ComposerEvent, cx| cx.notify()),
            // "Remove from list" says that the unsent message is forgotten.
            cx.subscribe(&title, |this, _, event: &TitleBarEvent, cx| {
                let TitleBarEvent::RepositoryRemoved(common) = event;
                this.composer.update(cx, |composer, cx| composer.forget_repository(common, cx));
            }),
            // C#: `Commands.Failed`: a handler that failed shows in the status row under the command's label.
            cx.subscribe(&commands, |this, _, failed: &CommandFailed, cx| {
                let label = this
                    .commands
                    .read(cx)
                    .get(&failed.id)
                    .map(|command| command.label().to_string())
                    .unwrap_or_else(|| failed.id.to_string());
                let error = OperationError::from_error(&failed.error, Some(&label));
                this.operations.update(cx, |tracker, cx| tracker.report_error(error, cx));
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
            composer,
            changes_actions,
            stash_actions,
            submodule_actions,
            updates: None,
            settings_feature: None,
            cherry_pick,
            history_actions,
            cherry_pick_actions,
            merge_actions,
            interrupted_merge,
            stopped_switch,
            starting: true,
            activation_refresh: None,
            was_deactivated: false,
            _subscriptions: subscriptions,
        };
        this.attach_handlers(cx);
        this
    }

    /// The banner of a stopped cherry-pick (C#: `CherryPick`).
    pub fn cherry_pick(&self) -> &Entity<CherryPickBanner> {
        &self.cherry_pick
    }

    pub fn history_actions(&self) -> &Entity<HistoryActions> {
        &self.history_actions
    }

    /// The banner of a merge that was interrupted, and what its buttons do.
    pub fn interrupted_merge(&self) -> &Entity<InterruptedMergeBanner> {
        &self.interrupted_merge
    }

    pub fn stopped_switch(&self) -> &Entity<StoppedSwitchBanner> {
        &self.stopped_switch
    }

    /// The Abort of a merge in progress.
    pub fn merge_actions(&self) -> &Entity<MergeActions> {
        &self.merge_actions
    }

    pub fn cherry_pick_actions(&self) -> &Entity<CherryPickActions> {
        &self.cherry_pick_actions
    }

    /// Gives History's actions the clipboard, the launcher, the editor and the file picker (C#: `shell.Platform`).
    pub fn set_platform(&mut self, services: &PlatformServices, cx: &mut Context<Self>) {
        let platform = HistoryPlatform::from(services);
        self.history_actions.update(cx, |actions, cx| actions.set_platform(platform, cx));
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
        let actions = self.title.update(cx, |title, cx| title.attach_actions(dialogs, files, hooks, os, cx));
        let (guard, composer) = (actions.read(cx).close_guard().clone(), self.composer.clone());
        guard.update(cx, |guard, _| guard.wait_also(move |cx| composer.read(cx).is_committing()));
        actions
    }

    /// The settings feature, once `attach_settings` made it (C#: `SettingsFeature`).
    pub fn settings_feature(&self) -> Option<&Rc<SettingsFeature>> {
        self.settings_feature.as_ref()
    }

    /// The update check, once `attach_settings` made it (C#: `Updates`). The desktop app's own start hands it the
    /// HTTP client (`UpdateCheck::enable`) before `start`.
    pub fn updates(&self) -> Option<&Entity<UpdateCheck>> {
        self.updates.as_ref()
    }

    /// Creates the update check and the settings feature, registers the settings commands and attaches the header's
    /// actions with the feature as their hooks. Call once, before `start`. C#: the constructor's
    /// `new UpdateCheck(...)`, `new SettingsFeature(...)` and `Title.AttachActions(Dialogs, Platform, SettingsFeature)`.
    pub fn attach_settings(&mut self, options: SettingsOptions, cx: &mut Context<Self>) -> Rc<SettingsFeature> {
        if let Some(feature) = &self.settings_feature {
            return feature.clone();
        }
        let SettingsOptions { platform, discovery, running, packaged } = options;
        let launcher = platform.shell.clone();
        self.attach_platform_commands(launcher.clone(), cx);
        let clock = self.workspace.read(cx).clock().clone();
        let updates = {
            let (settings, operations, shell, clock) =
                (self.settings.clone(), self.operations.clone(), platform.shell.clone(), clock.clone());
            cx.new(|cx| UpdateCheck::new(settings, operations, shell, clock, running, packaged, cx))
        };
        // History's actions take the same clipboard, launcher, editor and file picker.
        self.set_platform(&platform, cx);
        let files = platform.files.clone();
        let feature = SettingsFeature::new(
            SettingsParts {
                settings: self.settings.clone(),
                dialogs: self.dialogs.clone(),
                operations: self.operations.clone(),
                workspace: self.workspace.clone(),
                title: self.title.downgrade(),
                commands: self.commands.clone(),
                git: self.workspace.read(cx).git(),
                updates: updates.clone(),
                platform,
                discovery,
                clock,
            },
            cx,
        );
        feature.attach_commands(cx);
        // The update check starts after the first checkout's reads: it follows the workspace's opening.
        let follow = updates.clone();
        self._subscriptions.push(cx.observe(&self.workspace, move |this, workspace, cx| {
            let opening = workspace.read(cx).is_opening();
            let _ = this;
            follow.update(cx, |check, cx| check.set_workspace_opening(opening, cx));
        }));
        self.updates = Some(updates);
        self.settings_feature = Some(feature.clone());
        let actions = self.attach_header_actions(files, feature.clone(), cx);
        actions.update(cx, |actions, cx| actions.set_launcher(launcher, cx));
        feature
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

    /// The dialogs the shell shows (C#: `Dialogs`).
    pub fn dialogs(&self) -> &Entity<DialogService> {
        &self.dialogs
    }

    pub fn composer(&self) -> &Entity<ComposerViewModel> {
        &self.composer
    }

    pub fn changes_actions(&self) -> &Entity<ChangesActions> {
        &self.changes_actions
    }

    pub fn stash_actions(&self) -> &Entity<StashActions> {
        &self.stash_actions
    }

    pub fn submodule_actions(&self) -> &Entity<SubmoduleActions> {
        &self.submodule_actions
    }

    /// The identity the next commit would use (`None` while it is unknown or unusable).
    pub fn identity(&self, cx: &gpui::App) -> Option<Identity> {
        let composer = self.composer.read(cx);
        composer.identity().is_usable().then(|| composer.identity().identity.clone().map(Identity::from)).flatten()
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
        self.workspace.update(cx, |workspace, _| workspace.use_startup_read(startup));
    }

    /// Opens `path`, else the remembered checkout that the start-up read looks for (`use_startup_read`), or shows the
    /// welcome state. Without a start-up read nobody's list is opened by itself: renders, self-checks. C#: `Start`.
    pub fn start(&mut self, path: Option<&Path>, cx: &mut Context<Self>) {
        // The list as loaded, before this start's open adds its checkout: what the one-time speed-up offer counts.
        let listed = self.settings.read(cx).current().recent.clone();
        self.workspace.update(cx, |workspace, cx| match path {
            Some(path) => workspace.open(path, cx),
            None => workspace.open_remembered(cx),
        });
        self.starting = false;
        cx.notify();
        // After the opening began, which clears the status row. A damaged or unreadable file: its list is not there.
        if let Some(problem) = self.settings.read(cx).problem() {
            self.report_settings_problem(&problem, cx);
        }
        if let Some(feature) = self.settings_feature.clone() {
            feature.speed_up().update(cx, |speed_up, cx| speed_up.offer_once(listed, cx));
        }
        if let Some(updates) = self.updates.clone() {
            // After the startup open's reads, never in their way; nothing unless the desktop app enabled it.
            let opening = self.workspace.read(cx).is_opening();
            updates.update(cx, |check, cx| check.start_after_startup(opening, cx));
        }
    }

    /// Settings that cannot be saved are said on the status row from now on (C#: `settings.WriteFailed`). The writer's own
    /// thread tells it, which wakes the app from outside: the app's start asks for it, and a test that is about it.
    pub fn report_failed_saves(&mut self, cx: &mut Context<Self>) {
        let (not_saved, mut problems) = futures::channel::mpsc::unbounded::<SettingsProblem>();
        self.settings.read(cx).on_write_failed(move |problem| {
            let _ = not_saved.unbounded_send(problem.clone());
        });
        cx.spawn(async move |this, cx| {
            while let Some(problem) = problems.next().await {
                if this.update(cx, |this, cx| this.report_settings_problem(&problem, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// The settings file was damaged or unreadable at the start, or a save failed: the person reads it on the status row,
    /// with the whole message in Details.
    fn report_settings_problem(&mut self, problem: &SettingsProblem, cx: &mut Context<Self>) {
        let error = OperationError::from_text(&problem.message, Some("Settings"));
        self.operations.update(cx, |tracker, cx| tracker.report_error(error, cx));
    }

    /// The window lost activation: the next activation refreshes (R32's focus refresh).
    pub fn window_deactivated(&mut self, cx: &mut Context<Self>) {
        self.was_deactivated = true;
        self.workspace.update(cx, |workspace, _| workspace.set_window_active(false));
    }

    /// The window was activated again: after 500 ms (so a quick Alt+Tab does not read twice) the open checkout is
    /// re-read as background work, unless the watcher and the stamps show nothing changed (`refresh_if_changed`).
    pub fn window_activated(&mut self, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, _| workspace.set_window_active(true));
        if !std::mem::take(&mut self.was_deactivated) {
            return;
        }
        self.activation_refresh = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            this.update(cx, |this, cx| {
                // (while large files only come from a server, the checkout is the person's)
                let operations = this.operations.read(cx);
                let writing = operations.is_writing() && !operations.is_downloading();
                let workspace = this.workspace.read(cx);
                if !writing && workspace.has_session() && !workspace.is_opening() {
                    this.workspace.update(cx, |workspace, cx| workspace.refresh_if_changed(cx));
                }
            })
            .ok();
        }));
    }

    /// C#: `AttachHandlers` (the handlers whose work is ported; views set the view-level ones: panes, search focus,
    /// the comparison's previous and next change, the selectors).
    fn attach_handlers(&self, cx: &mut Context<Self>) {
        let workspace = self.workspace.downgrade();
        let operations = self.operations.downgrade();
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

        let has_workspace = {
            let workspace = workspace.clone();
            move |cx: &gpui::App| workspace.upgrade().is_some_and(|workspace| workspace.read(cx).has_session())
        };
        let writing = {
            let operations = operations.clone();
            move |what: Option<Beside>, cx: &gpui::App| {
                let tracker = operations.upgrade()?;
                let tracker = tracker.read(cx);
                match what {
                    Some(what) => tracker.holds_off(what),
                    None => tracker.writing_reason(),
                }
            }
        };
        self.commands.update(cx, |commands, cx| {
            for (id, handler) in handlers {
                commands.set_handler(id, handler, cx);
            }
            commands.set_context(has_workspace, writing, cx);
        });
    }

    /// The handlers that need the platform's launcher (C#: `AttachHandlers`' `Platform.Shell` ones): the project's page
    /// (the app icon), the checkout's folder and a terminal in it
    /// (the status row), and the error's details dialog. A launch that fails is shown in the status row under the
    /// command's label.
    fn attach_platform_commands(&self, launcher: Arc<dyn ShellLauncher>, cx: &mut Context<Self>) {
        let (workspace, operations, dialogs) =
            (self.workspace.downgrade(), self.operations.downgrade(), self.dialogs.downgrade());
        let launch = {
            let operations = operations.clone();
            move |label: &'static str, launcher: Arc<dyn ShellLauncher>, work: LaunchWork, cx: &mut gpui::App| {
                let operations = operations.clone();
                cx.spawn(async move |cx| {
                    let result = cx
                        .background_spawn(crate::threading::caught_into(async move { work(launcher.as_ref()) }))
                        .await;
                    if let Err(error) = result {
                        let error = OperationError::from_text(error.message(), Some(label));
                        operations.update(cx, |tracker, cx| tracker.report_error(error, cx)).ok();
                    }
                })
                .detach();
            }
        };
        let mut handlers: Vec<(&str, CommandHandler)> = Vec::new();
        {
            let (launcher, launch) = (launcher.clone(), launch.clone());
            handlers.push((
                workspace_commands::OPEN_PROJECT_PAGE,
                CommandHandler::new(move |_, cx| {
                    launch(
                        "Simple Git Desktop on GitHub",
                        launcher.clone(),
                        Box::new(|shell| shell.open_uri(UpdateCheck::PROJECT_PAGE)),
                        cx,
                    );
                }),
            ));
        }
        for (id, label, terminal) in [
            (workspace_commands::OPEN_FOLDER, "Open the checkout folder", false),
            (workspace_commands::OPEN_TERMINAL, "Open a terminal in the checkout", true),
        ] {
            let (launcher, launch, workspace) = (launcher.clone(), launch.clone(), workspace.clone());
            handlers.push((
                id,
                CommandHandler::new(move |_, cx| {
                    let Some(path) = workspace
                        .upgrade()
                        .and_then(|workspace| workspace.read(cx).session().map(|session| session.checkout_path()))
                    else {
                        return;
                    };
                    let work: LaunchWork = if terminal {
                        Box::new(move |shell| shell.open_terminal(&path))
                    } else {
                        Box::new(move |shell| shell.open_folder(&path))
                    };
                    launch(label, launcher.clone(), work, cx);
                }),
            ));
        }
        // The app can't join a branch with its upstream yet.
        handlers.push((
            repository_commands::RESOLVE_DIVERGED,
            CommandHandler::delegating(|_| Some(workspace_commands::OPEN_TERMINAL.into())),
        ));
        {
            let (run, when) = (operations.clone(), operations.clone());
            handlers.push((
                workspace_commands::SHOW_ERROR_DETAILS,
                CommandHandler::new(move |_, cx| {
                    let Some(tracker) = run.upgrade() else { return };
                    let Some(error) = tracker.read(cx).error().cloned() else { return };
                    let title = match error.operation.as_deref() {
                        Some(operation) if !operation.is_empty() => operation.trim_end_matches('…').to_string(),
                        _ => "Operation details".to_string(),
                    };
                    if let Some(dialogs) = dialogs.upgrade() {
                        dialogs.update(cx, |dialogs, cx| {
                            // Nothing waits for the answer: the dialog only informs.
                            drop(dialogs.show_message(
                                title,
                                error.summary.clone(),
                                Some(error.details.as_str()),
                                true,
                                cx,
                            ));
                        });
                    }
                })
                .when(move |cx| when.upgrade().is_some_and(|tracker| tracker.read(cx).has_error())),
            ));
        }
        self.commands.update(cx, |commands, cx| {
            for (id, handler) in handlers {
                commands.set_handler(id, handler, cx);
            }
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
