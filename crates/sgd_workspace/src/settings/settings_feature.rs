//! Port of `Settings/SettingsFeature.cs`: the settings feature the shell owns. Settings, commit identities,
//! Repository settings (alias, identity, remotes, authentication), GitHub accounts, the external editor, Copy
//! diagnostics, and what other features call. UI thread.
//!
//! - `open_settings`, `edit_identities`, `show_github_accounts` and `open_repository_settings` open the dialogs (one
//!   Repository settings at a time).
//! - `open_in_editor` opens a file in the editor chosen in Settings (Export patch, Open in editor).
//! - `forget_repository` clears a removed repository's identity and remote authentication.
//! - `authentication_for` gives the saved mode per remote for fetch, pull, push, rewrite and clone.
//! - It is the header's `HeaderHooks`: the speed-up after an add, the clone dialog's authentication fields, "Add
//!   remote…" and Repository settings from the repository flyout.
//! - `SettingsShell` (the dialogs' view of the shell) is `ShellSide`, over the workspace controller and the title bar.
//!
//! Deviations: `ViewPrewarm` (the frontend builds the dialog views at idle) is not here: views are not built ahead
//! in GPUI. The UI scale Copy diagnostics reports is told by the window (`set_ui_scale`). Where C# waits with
//! `Task.Delay(2 s)` after the first open to discover tools, the timer is the executor's.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AppContext as _, Entity, Subscription, Task, WeakEntity};
use sgd_core::{Cancel, Git, RepositoryLocation};

use super::{
    AuthenticationFields, AuthenticationRules, CommitIdentities, DiagnosticsFacts, DiagnosticsReport,
    GitAuthentication, GitHubAccountsDialog, IdentitiesDialog, IdentityEditor, OpenCheckout, PathKeys,
    RecentRepository, RemoteAuthenticationStore, RepositoryDiagnostics, RepositoryPreferences,
    RepositorySettingsDialog, SettingsDialog, SettingsHost, SettingsShell, SettingsStore, SpeedUpFeature, UpdateCheck,
};
use crate::commands::{CommandRegistry, repository_commands, settings_commands};
use crate::dialogs::{Completion, DialogModel, DialogService};
use crate::header::HeaderHooks;
use crate::operations::{OperationError, OperationTracker};
use crate::platform::{KnownFolder, PlatformServices, ShellLaunchError, ToolDiscovery};
use crate::shell::TitleBarViewModel;
use crate::threading::Clock;
use crate::workflow::{WorkspaceController, WorkspaceEvent, WorkspaceSession};

/// The status-row notice after Copy diagnostics.
pub const DIAGNOSTICS_COPIED_NOTICE: &str = "Diagnostics copied. Paste them into your bug report.";

/// Each read of Copy diagnostics gives up after this long ("unknown" in the text).
pub const DIAGNOSTICS_READ_LIMIT: Duration = Duration::from_secs(3);

/// The Settings command's tooltip once more than one Git or editor was found.
pub const SETTINGS_WITH_TOOLS_DESCRIPTION: &str = "Settings and available tools";

/// What the feature is made from (C#: the shell it is constructed with).
pub struct SettingsParts {
    pub settings: Entity<SettingsStore>,
    pub dialogs: Entity<DialogService>,
    pub operations: Entity<OperationTracker>,
    pub workspace: Entity<WorkspaceController>,
    pub title: WeakEntity<TitleBarViewModel>,
    pub commands: Entity<CommandRegistry>,
    pub updates: Entity<UpdateCheck>,
    pub platform: PlatformServices,
    pub discovery: Arc<ToolDiscovery>,
    pub clock: Arc<dyn Clock>,
    /// The built-in Git engine (`Git::native`): what Settings uses when no checkout is open.
    pub git: Git,
}

/// The shell's side of the settings dialogs (`SettingsShell`) over the workspace controller.
struct ShellSide {
    workspace: Entity<WorkspaceController>,
    operations: Entity<OperationTracker>,
    title: WeakEntity<TitleBarViewModel>,
    speed_up: Entity<SpeedUpFeature>,
}

impl SettingsShell for ShellSide {
    fn session(&self, cx: &App) -> Option<OpenCheckout> {
        self.workspace.read(cx).session().map(|session| OpenCheckout {
            git: session.git.clone(),
            location: session.location.clone(),
            main_path: session.main_path.clone(),
            checkout_path: session.checkout_path(),
        })
    }

    /// The title bar re-reads the remotes (the sync verb follows an added or removed remote) and the open checkout
    /// refreshes if it is that repository and idle (R32).
    fn repository_saved(&self, common_directory: &str, cx: &mut App) {
        let Some(session) = self.workspace.read(cx).session().cloned() else { return };
        if !PathKeys::same(Some(&session.location.common_directory.to_string_lossy()), Some(common_directory)) {
            return;
        }
        self.title.update(cx, |title, cx| title.refresh_remotes(cx)).ok();
        let idle = !self.workspace.read(cx).is_opening() && !self.operations.read(cx).is_writing();
        if idle {
            self.workspace.update(cx, |workspace, cx| workspace.refresh(true, cx));
        }
    }

    fn apply_speed_up(&self, on: bool, git: Git, location: RepositoryLocation, caption: String, cx: &mut App) {
        self.speed_up.update(cx, |feature, cx| {
            if on {
                feature.turn_on(git, location, caption, false, cx).detach();
            } else {
                feature.turn_off(git, location, caption, cx).detach();
            }
        });
    }
}

/// C#: `SettingsFeature`.
pub struct SettingsFeature {
    host: SettingsHost,
    speed_up: Entity<SpeedUpFeature>,
    workspace: Entity<WorkspaceController>,
    title: WeakEntity<TitleBarViewModel>,
    commands: Entity<CommandRegistry>,
    repository_dialog: RefCell<Option<Entity<RepositorySettingsDialog>>>,
    ui_scale: Cell<f64>,
    subscriptions: RefCell<Vec<Subscription>>,
    prewarm: RefCell<Task<()>>,
    prewarmed: Cell<bool>,
}

impl SettingsFeature {
    pub fn new(parts: SettingsParts, cx: &mut App) -> Rc<Self> {
        let SettingsParts {
            settings,
            dialogs,
            operations,
            workspace,
            title,
            commands,
            updates,
            platform,
            discovery,
            clock,
            git,
        } = parts;
        let speed_up = {
            let (workspace, settings, operations, os) =
                (workspace.clone(), settings.clone(), operations.clone(), discovery.probe().os());
            cx.new(|_| SpeedUpFeature::new(workspace, settings, operations, os))
        };
        let side = Rc::new(ShellSide {
            workspace: workspace.clone(),
            operations: operations.clone(),
            title: title.clone(),
            speed_up: speed_up.clone(),
        });
        let host = SettingsHost::new(settings, dialogs, operations, updates, platform, discovery, clock, git, side, cx);
        Rc::new(Self {
            host,
            speed_up,
            workspace,
            title,
            commands,
            repository_dialog: RefCell::new(None),
            ui_scale: Cell::new(1.0),
            subscriptions: RefCell::new(Vec::new()),
            prewarm: RefCell::new(Task::ready(())),
            prewarmed: Cell::new(false),
        })
    }

    /// What every dialog is made with.
    pub fn host(&self) -> &SettingsHost {
        &self.host
    }

    /// "Speed up Git": Git's file monitor and untracked-files cache per repository.
    pub fn speed_up(&self) -> &Entity<SpeedUpFeature> {
        &self.speed_up
    }

    /// "Check for updates": the setting in Settings and the status-row notice (the shell owns it).
    pub fn updates(&self) -> &Entity<UpdateCheck> {
        &self.host.updates
    }

    /// The window's UI scale, which Copy diagnostics reports (C#: `ShellViewModel.UiScale`).
    pub fn set_ui_scale(&self, scale: f64) {
        self.ui_scale.set(scale);
    }

    // ------------------------------------------------------------------ APIs for other features

    /// Opens `file` in the editor chosen in Settings, else the OS default editor.
    pub fn open_in_editor(&self, file: &str, cx: &mut App) -> Task<Result<(), ShellLaunchError>> {
        let editor = self.host.platform.editor.clone();
        let chosen = self.host.settings.read(cx).current().editor_path.clone().filter(|path| !path.trim().is_empty());
        let file = file.to_string();
        cx.background_spawn(crate::threading::caught_into(
            async move { editor.open_in_editor(chosen.as_deref(), &file) },
        ))
    }

    /// Clears the repository's saved identity choice and every saved remote authentication.
    pub fn forget_repository(&self, common_directory: &str, cx: &mut App) {
        RepositoryPreferences::forget(&self.host.settings, common_directory, cx);
    }

    /// Saved authentication by remote name, for Core's fetch, pull and push.
    pub fn authentication_for(&self, common_directory: &str, cx: &App) -> BTreeMap<String, GitAuthentication> {
        RemoteAuthenticationStore::for_repository(self.host.settings.read(cx).current(), common_directory)
    }

    pub fn authentication_for_remote(
        &self,
        common_directory: &str,
        remote: &str,
        cx: &App,
    ) -> Option<GitAuthentication> {
        RemoteAuthenticationStore::get(self.host.settings.read(cx).current(), common_directory, remote)
    }

    // ------------------------------------------------------------------ Copy diagnostics

    /// Copies `collect_diagnostics`'s text to the clipboard and says so in the status row.
    pub fn copy_diagnostics(self: &Rc<Self>, cx: &mut App) -> Task<()> {
        let text = self.collect_diagnostics(cx);
        let this = self.clone();
        cx.spawn(async move |cx| {
            let text = text.await;
            cx.update(|cx| {
                match this.host.platform.clipboard.set_text(&text, cx) {
                    Ok(()) => {
                        this.host.operations.update(cx, |tracker, cx| {
                            tracker.show_notice(Some(DIAGNOSTICS_COPIED_NOTICE.into()), Vec::new(), cx)
                        });
                        this.host.diagnostics_copied(cx);
                    }
                    Err(error) => this.host.operations.update(cx, |tracker, cx| {
                        tracker.report_error(OperationError::from_error(&error, Some("Copy diagnostics")), cx)
                    }),
                };
            });
        })
    }

    /// The text Copy diagnostics copies (`DiagnosticsReport`): versions, edition, OS, runtime, the Git engine,
    /// scale and theme, and for an open repository only counts and switches. Reads only what is loaded or cheap,
    /// each on a worker with a 3-second limit; what could not be read says "unknown".
    pub fn collect_diagnostics(&self, cx: &mut App) -> Task<String> {
        let host = self.host.clone();
        let session = self.workspace.read(cx).session().cloned();
        let cache = self.title.upgrade().map(|title| title.read(cx).cache().clone());
        let (packaged, running) = (!host.updates.read(cx).is_offered(), host.updates.read(cx).running().cloned());
        let (theme, is_dark) = {
            let theme = host.platform.theme.read(cx);
            (theme.preference(), theme.is_dark())
        };
        let ui_scale = self.ui_scale.get();
        let home = host.discovery.probe().folder(KnownFolder::Home);
        let speed_up_read = host.speed_up_read.clone();
        cx.spawn(async move |cx| {
            let process = cx
                .background_spawn(crate::threading::caught(async move {
                    DiagnosticsReport::process(packaged, running.as_ref(), &DiagnosticsReport::read_os_version())
                }))
                .await;
            // A report that could not be made says so; it is never a report with made-up facts.
            let process = match process {
                Ok(process) => process,
                Err(error) => return format!("The diagnostics could not be collected.\n\n{error}"),
            };
            let repository = match session {
                Some(session) => {
                    let (git, location) = (session.git.clone(), session.location.clone());
                    let worktrees_and_remotes = {
                        let (git, location) = (git.clone(), location.clone());
                        // A read that panicked is "unknown" in the report, like one that took too long.
                        let job = cx.background_spawn(crate::threading::caught(async move {
                            cache.and_then(|cache| cache.read_inventory(&git, &location).ok())
                        }));
                        limited(cx, job).await.and_then(Result::ok).flatten()
                    };
                    let submodules = {
                        let (git, location) = (git.clone(), location.clone());
                        let job = cx.background_spawn(crate::threading::caught(async move {
                            git.list_submodule_checkouts(&location).map(|list| list.len())
                        }));
                        limited(cx, job).await.and_then(Result::ok).flatten()
                    };
                    let (mut file_monitor, mut untracked_cache) = (None, None);
                    // The built-in engine uses neither of Git's speed-ups: both are off for it, also where the
                    // repository's configuration turns them on for a Git program.
                    if !location.is_bare && git.is_native() {
                        let (git, location) = (git.clone(), location.clone());
                        let job = cx.background_spawn(crate::threading::caught(async move {
                            git.read_native_refresh(&location).ok()
                        }));
                        if let Some(state) = limited(cx, job).await.and_then(Result::ok).flatten() {
                            let off = |set: bool| {
                                if set { "off (on in the configuration, not used here)" } else { "off" }.to_string()
                            };
                            file_monitor = Some(off(state.git_file_monitor));
                            untracked_cache = Some(off(state.git_untracked_cache));
                        }
                    } else if !location.is_bare {
                        let cancel = Cancel::new();
                        let (git, location, read, cancel_read) =
                            (git.clone(), location.clone(), speed_up_read.clone(), cancel.clone());
                        let job = cx.background_spawn(crate::threading::caught(async move {
                            read.read(&git, &location, &cancel_read).ok()
                        }));
                        let state = limited(cx, job).await.and_then(Result::ok).flatten();
                        cancel.cancel();
                        if let Some(state) = state {
                            file_monitor = Some(if state.custom_file_monitor {
                                "a hook".to_string()
                            } else if state.file_monitor_on {
                                "on".to_string()
                            } else if let Some(reason) =
                                state.file_monitor_unavailable.as_deref().filter(|reason| !reason.is_empty())
                            {
                                format!("off ({})", reason.trim_end_matches('.'))
                            } else {
                                "off".to_string()
                            });
                            untracked_cache = Some(if state.untracked_cache_on { "on" } else { "off" }.to_string());
                        }
                    }
                    Some(RepositoryDiagnostics {
                        bare: location.is_bare,
                        worktrees: worktrees_and_remotes.as_ref().map(|inventory| inventory.worktrees.len()),
                        submodules,
                        remotes: worktrees_and_remotes.as_ref().map(|inventory| inventory.remotes.len()),
                        file_monitor,
                        untracked_cache,
                        operation: session.status.operation.clone(),
                    })
                }
                None => None,
            };
            let facts = DiagnosticsFacts {
                app_version: process.version,
                edition: process.edition,
                operating_system: process.os,
                runtime: process.runtime,
                process_architecture: process.process,
                os_architecture: process.os_architecture,
                git_engine: sgd_core::engine_description(),
                ui_scale,
                theme,
                is_dark,
                repository_open: repository.is_some(),
                repository,
            };
            let user = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).ok();
            DiagnosticsReport::format(
                &facts,
                Some(&home).filter(|home| !home.is_empty()).map(String::as_str),
                user.as_deref(),
            )
        })
    }

    // ------------------------------------------------------------------ dialogs

    pub fn open_settings(&self, cx: &mut App) -> Completion {
        let dialog = cx.new(|cx| SettingsDialog::new(self.host.clone(), cx));
        self.host.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog, cx))
    }

    /// The identities manager on its own: Save writes the profiles at once.
    pub fn edit_identities(&self, cx: &mut App) -> Completion {
        let settings = self.host.settings.read(cx).current();
        let profiles = settings.author_profiles.clone();
        let editor = IdentityEditor::new(&profiles, &CommitIdentities::detected(settings, profiles.clone(), None));
        let host = self.host.clone();
        let dialog = cx.new(|_| IdentitiesDialog::new(host, editor, false));
        let shown = self.host.dialogs.update(cx, |dialogs, cx| dialogs.show_over(dialog.clone(), cx));
        dialog.update(cx, |dialog, cx| dialog.offer_global_identity(cx));
        shown
    }

    /// GitHub accounts. `backend`: GCM access (tests pass a fake; `None` uses Git's credential-manager).
    pub fn show_github_accounts(&self, backend: Option<Arc<dyn super::GitHubAccounts>>, cx: &mut App) -> Completion {
        let host = self.host.clone();
        let dialog = cx.new(|cx| GitHubAccountsDialog::new(host, backend, cx));
        self.host.dialogs.update(cx, |dialogs, cx| dialogs.show_over(dialog, cx))
    }

    /// Repository settings for a registered repository (or the open one). One at a time: a second request while it
    /// is open does nothing (inconsistency 17). `None` when nothing opened.
    pub fn open_repository_settings(&self, entry: Option<RecentRepository>, cx: &mut App) -> Option<Completion> {
        if self.repository_dialog_open(cx) {
            return None;
        }
        if let Some(title) = self.title.upgrade() {
            title.update(cx, |title, cx| title.close_flyouts(cx));
        }
        let session = self.workspace.read(cx).session().cloned();
        let entry = match entry {
            Some(entry) => entry,
            None => {
                let session = session.as_ref()?;
                let common = session.location.common_directory.to_string_lossy().into_owned();
                let registered = self
                    .host
                    .settings
                    .read(cx)
                    .current()
                    .recent
                    .iter()
                    .find(|item| PathKeys::same(Some(&item.common_directory), Some(&common)))
                    .cloned();
                registered.unwrap_or_else(|| {
                    RecentRepository::new(common, session.main_path.clone(), session.checkout_path(), None)
                })
            }
        };
        // The open checkout, or (for a repository that is not open) found behind the open dialog: it opens at once.
        let path = session
            .as_ref()
            .filter(|session| {
                PathKeys::same(
                    Some(&entry.common_directory),
                    Some(&session.location.common_directory.to_string_lossy()),
                )
            })
            .map(|session| session.checkout_path());
        let host = self.host.clone();
        let dialog = cx.new(|cx| RepositorySettingsDialog::new(host, entry, path, cx));
        *self.repository_dialog.borrow_mut() = Some(dialog.clone());
        Some(self.host.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog, cx)))
    }

    /// The Repository settings dialog that is open, if any (tests).
    pub fn open_repository_dialog(&self, cx: &App) -> Option<Entity<RepositorySettingsDialog>> {
        self.repository_dialog.borrow().clone().filter(|dialog| !dialog.read(cx).dialog().is_closed())
    }

    fn repository_dialog_open(&self, cx: &App) -> bool {
        self.open_repository_dialog(cx).is_some()
    }

    // ------------------------------------------------------------------ commands

    /// Registers the handlers of the settings commands and `repository.settings`, and follows the first open to
    /// discover tools in the background (with several Git installations or editors the Settings tooltip says so; R32:
    /// "Settings and available tools"). C#: `AttachCommands`.
    pub fn attach_commands(self: &Rc<Self>, cx: &mut App) {
        use crate::commands::CommandHandler;
        let weak = Rc::downgrade(self);
        let mut handlers: Vec<(&'static str, CommandHandler)> = Vec::new();
        {
            let (run, when) = (weak.clone(), weak.clone());
            handlers.push((
                settings_commands::OPEN_SETTINGS,
                CommandHandler::new(move |_, cx| {
                    if let Some(this) = run.upgrade() {
                        drop(this.open_settings(cx));
                    }
                })
                .when(move |cx| when.upgrade().is_some_and(|this| !this.host.dialogs.read(cx).is_open())),
            ));
        }
        {
            let run = weak.clone();
            handlers.push((
                settings_commands::EDIT_IDENTITIES,
                CommandHandler::new(move |_, cx| {
                    if let Some(this) = run.upgrade() {
                        drop(this.edit_identities(cx));
                    }
                }),
            ));
        }
        {
            let run = weak.clone();
            handlers.push((
                settings_commands::GITHUB_ACCOUNTS,
                CommandHandler::new(move |_, cx| {
                    if let Some(this) = run.upgrade() {
                        drop(this.show_github_accounts(None, cx));
                    }
                }),
            ));
        }
        {
            let run = weak.clone();
            handlers.push((
                settings_commands::COPY_DIAGNOSTICS,
                CommandHandler::new(move |_, cx| {
                    if let Some(this) = run.upgrade() {
                        this.copy_diagnostics(cx).detach();
                    }
                }),
            ));
        }
        {
            let (run, when) = (weak.clone(), weak.clone());
            handlers.push((
                settings_commands::CONFIGURE_REMOTE,
                CommandHandler::new(move |_, cx| {
                    if let Some(this) = run.upgrade() {
                        drop(this.open_repository_settings(None, cx));
                    }
                })
                .when(move |cx| when.upgrade().is_some_and(|this| this.can_open_repository_settings(cx))),
            ));
        }
        {
            let (run, when) = (weak.clone(), weak);
            handlers.push((
                repository_commands::REPOSITORY_SETTINGS,
                CommandHandler::new(move |_, cx| {
                    if let Some(this) = run.upgrade() {
                        drop(this.open_repository_settings(None, cx));
                    }
                })
                .when(move |cx| when.upgrade().is_some_and(|this| this.can_open_repository_settings(cx))),
            ));
        }
        self.commands.update(cx, |commands, cx| {
            for (id, handler) in handlers {
                commands.set_handler(id, handler, cx);
            }
        });
        // The Settings command follows the dialogs: it is disabled while one is open.
        let commands = self.commands.clone();
        let observed = cx.observe(&self.host.dialogs, move |_, cx| {
            commands.update(cx, |commands, cx| commands.refresh(settings_commands::OPEN_SETTINGS, cx));
        });
        let this = Rc::downgrade(self);
        let opened = cx.subscribe(&self.workspace, move |_, event: &WorkspaceEvent, cx| {
            if matches!(event, WorkspaceEvent::Opened)
                && let Some(this) = this.upgrade()
            {
                this.prewarm_after_open(cx);
            }
        });
        self.subscriptions.borrow_mut().extend([observed, opened]);
    }

    fn can_open_repository_settings(&self, cx: &App) -> bool {
        self.workspace.read(cx).has_session() && !self.repository_dialog_open(cx)
    }

    /// After the first checkout is usable, discover editors in the background (once). (There is no Git to discover.)
    fn prewarm_after_open(self: &Rc<Self>, cx: &mut App) {
        // The first open is the only one that prewarms.
        if self.prewarmed.replace(true) {
            return;
        }
        let (host, commands) = (self.host.clone(), self.commands.clone());
        *self.prewarm.borrow_mut() = cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let tools = cx.update(|cx| host.tools(cx));
            let catalog = tools.await;
            if catalog.editors.len() > 1 {
                cx.update(|cx| {
                    commands.update(cx, |commands, cx| {
                        commands.set_description(settings_commands::OPEN_SETTINGS, SETTINGS_WITH_TOOLS_DESCRIPTION, cx)
                    })
                });
            }
        });
    }
}

/// `job`'s result, or `None` when it did not finish within `DIAGNOSTICS_READ_LIMIT` (the read keeps going, unused).
async fn limited<T: 'static>(cx: &mut gpui::AsyncApp, job: Task<T>) -> Option<T> {
    let limit = cx.background_executor().timer(DIAGNOSTICS_READ_LIMIT);
    let (job, limit) = (std::pin::pin!(job), std::pin::pin!(limit));
    match futures::future::select(job, limit).await {
        futures::future::Either::Left((value, _)) => Some(value),
        futures::future::Either::Right(_) => None,
    }
}

impl HeaderHooks for SettingsFeature {
    fn speed_up_after_added(&self, session: &WorkspaceSession, silent: bool, cx: &mut App) {
        self.speed_up.update(cx, |feature, cx| feature.after_added(session, silent, cx).detach());
    }

    fn forget_repository(&self, common_directory: &str, cx: &mut App) {
        SettingsFeature::forget_repository(self, common_directory, cx);
    }

    fn clone_authentication(&self, cx: &mut App) -> Option<Entity<AuthenticationFields>> {
        let (discovery, files) = (self.host.discovery.clone(), self.host.platform.files.clone());
        Some(cx.new(|_| AuthenticationFields::new(discovery, Some(files)).for_clone()))
    }

    fn configure_remote(&self, cx: &mut App) -> bool {
        self.can_open_repository_settings(cx) && self.open_repository_settings(None, cx).is_some()
    }

    fn open_repository_settings(&self, entry: Option<RecentRepository>, cx: &mut App) -> bool {
        SettingsFeature::open_repository_settings(self, entry, cx).is_some()
    }

    fn may_prompt(&self, authentication: Option<&sgd_core::GitAuthentication>, url: Option<&str>) -> bool {
        let stored = authentication.map(GitAuthentication::from_core);
        AuthenticationRules::may_prompt(stored.as_ref(), url)
    }
}
