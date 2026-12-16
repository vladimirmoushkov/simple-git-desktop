//! What the settings dialogs take from the shell: the part of C#'s `SettingsFeature` they call (`Settings`,
//! `Dialogs`, `Operations`, `Updates`, `Theme`, `Files`, `Shell`, `Os`, `Time`, `Discovery`, `GitPath`, `Tools`,
//! `GitAsync`, `GlobalIdentityAsync`, `CreateAuthenticationFields`), plus the shell's own side as a trait
//! (`SettingsShell`: the open checkout, `UseGit`, `RepositorySaved`, the speed-up operations).
//!
//! `SettingsFeature` itself (its commands, `OpenSettingsAsync` and the other openers, Copy diagnostics'
//! orchestration, `UseGit`, `RepositorySaved`, the prewarm) is left to the lead, who owns the shell it wires to; a
//! `SettingsHost` is what that wiring hands to every dialog.
//!
//! Deviations: the caches C# keeps as `Task` fields are shared futures (`SharedFuture`), so several waiters can
//! await one read; the global identity read's 3 s limit stops waiting for Git rather than killing it (Core's
//! `configured_identity` takes no token).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt as _;
use futures::future::{LocalBoxFuture, Shared};
use gpui::{App, AppContext as _, Entity, EventEmitter};
use sgd_core::{Cancel, Git, GitSpeedUpState, RepositoryLocation};

use super::{AuthenticationFields, GitIdentity, SettingsStore, UpdateCheck};
use crate::dialogs::DialogService;
use crate::operations::OperationTracker;
use crate::platform::{OsFamily, PlatformServices, ToolCatalog, ToolDiscovery};
use crate::signin::{SignInEngines, SignInFlow, adapter};
use crate::threading::Clock;

/// A read several parties wait for (C#: a `Task` field awaited twice).
pub type SharedFuture<T> = Shared<LocalBoxFuture<'static, T>>;

/// A read cached once per host.
type CachedRead<T> = Rc<RefCell<Option<SharedFuture<T>>>>;

/// Makes a shared future of a ready value.
pub fn ready_shared<T: Clone + 'static>(value: T) -> SharedFuture<T> {
    futures::future::ready(value).boxed_local().shared()
}

/// The open checkout as the settings dialogs need it. C#: `WorkspaceSession` (`Git`, `Location`, `MainPath`,
/// `CheckoutPath`).
#[derive(Debug, Clone)]
pub struct OpenCheckout {
    pub git: Git,
    pub location: RepositoryLocation,
    pub main_path: String,
    pub checkout_path: String,
}

/// The shell's side of the settings dialogs. The lead implements it over the workspace.
pub trait SettingsShell {
    /// The open checkout, if any (C#: `Workspace.Session`).
    fn session(&self, cx: &App) -> Option<OpenCheckout>;

    /// A repository's settings were saved: re-read its remotes and refresh the open checkout if it is that
    /// repository and idle (C#: `RepositorySaved`).
    fn repository_saved(&self, common_directory: &str, cx: &mut App);

    /// Turns "Speed up Git" on (`on`) or off for a repository after Save, as a tracked operation (C#:
    /// `SpeedUpFeature.TurnOnAsync` and `TurnOffAsync`). Called once the dialog has closed.
    fn apply_speed_up(&self, on: bool, git: Git, location: RepositoryLocation, caption: String, cx: &mut App);
}

/// The Git read the Repository settings checkbox shows (tests replace it). C#: `ISpeedUpGit.ReadAsync`.
pub trait SpeedUpRead: Send + Sync {
    fn read(&self, git: &Git, location: &RepositoryLocation, cancel: &Cancel) -> anyhow::Result<GitSpeedUpState>;
}

/// Core's read. C#: `CoreSpeedUpGit`.
pub struct CoreSpeedUpRead;

impl SpeedUpRead for CoreSpeedUpRead {
    fn read(&self, git: &Git, location: &RepositoryLocation, cancel: &Cancel) -> anyhow::Result<GitSpeedUpState> {
        git.read_speed_up(location, cancel)
    }
}

/// Raised once Copy diagnostics put its text on the clipboard (the open Settings says so).
/// C#: `SettingsFeature.DiagnosticsCopied`.
#[derive(Debug, Clone, Copy)]
pub struct DiagnosticsCopied;

/// The entity `DiagnosticsCopied` is raised on.
#[derive(Default)]
pub struct DiagnosticsSignal;

impl EventEmitter<DiagnosticsCopied> for DiagnosticsSignal {}

/// What every settings dialog is made with. Cheap to clone.
#[derive(Clone)]
pub struct SettingsHost {
    pub settings: Entity<SettingsStore>,
    pub dialogs: Entity<DialogService>,
    pub operations: Entity<OperationTracker>,
    pub updates: Entity<UpdateCheck>,
    pub platform: PlatformServices,
    pub discovery: Arc<ToolDiscovery>,
    pub clock: Arc<dyn Clock>,
    /// The built-in Git engine, for settings work when no checkout is open.
    engine: Git,
    pub shell: Rc<dyn SettingsShell>,
    pub speed_up_read: Arc<dyn SpeedUpRead>,
    pub diagnostics: Entity<DiagnosticsSignal>,
    tools: Rc<RefCell<Option<SharedFuture<ToolCatalog>>>>,
    sign_in_engines: Rc<RefCell<SignInEngines>>,
    global_identity: CachedRead<Option<GitIdentity>>,
}

impl SettingsHost {
    /// The limit on reading the global Git identity.
    pub const GLOBAL_IDENTITY_LIMIT: Duration = Duration::from_secs(3);

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        settings: Entity<SettingsStore>,
        dialogs: Entity<DialogService>,
        operations: Entity<OperationTracker>,
        updates: Entity<UpdateCheck>,
        platform: PlatformServices,
        discovery: Arc<ToolDiscovery>,
        clock: Arc<dyn Clock>,
        engine: Git,
        shell: Rc<dyn SettingsShell>,
        cx: &mut App,
    ) -> Self {
        Self {
            settings,
            dialogs,
            operations,
            updates,
            platform,
            discovery,
            clock,
            engine,
            shell,
            speed_up_read: Arc::new(CoreSpeedUpRead),
            diagnostics: cx.new(|_| DiagnosticsSignal),
            tools: Rc::new(RefCell::new(None)),
            sign_in_engines: Rc::new(RefCell::new(Rc::new(adapter::engine_for))),
            global_identity: Rc::new(RefCell::new(None)),
        }
    }

    /// Replaces the engine the sign-in dialogs answer to (tests and renders use a fake: no network, no store).
    pub fn set_sign_in_engine(&self, engines: SignInEngines) {
        *self.sign_in_engines.borrow_mut() = engines;
    }

    /// The sign-in flow of one remote operation on `git` (a connection check): the dialogs open over the open dialog.
    pub fn sign_in_flow(&self, git: &Git) -> Rc<SignInFlow> {
        let engine = (self.sign_in_engines.borrow())(git);
        Rc::new(SignInFlow::new(engine, self.dialogs.clone(), Some(self.settings.clone()), self.os()))
    }

    /// Takes back, in the running app, the Windows account approvals (origins) and the certificates (host, port) the
    /// person removed in Settings: the engine of the app and the one of the open checkout stop honouring them now.
    pub fn forget_trust(&self, windows: &[String], certificates: &[(String, u16)], cx: &App) {
        if windows.is_empty() && certificates.is_empty() {
            return;
        }
        let mut gits = vec![self.engine.clone()];
        if let Some(session) = self.shell.session(cx) {
            gits.push(session.git);
        }
        for git in gits {
            let engine = (self.sign_in_engines.borrow())(&git);
            for origin in windows {
                engine.forget_windows_account(origin);
            }
            for (host, port) in certificates {
                engine.forget_certificate(host, *port);
            }
        }
    }

    pub fn os(&self) -> OsFamily {
        self.discovery.probe().os()
    }

    /// Installed editors, discovered once per session on a worker. C#: `Tools`. (Git is not discovered: the app has its
    /// own engine.)
    pub fn tools(&self, cx: &mut App) -> SharedFuture<ToolCatalog> {
        if let Some(tools) = &*self.tools.borrow() {
            return tools.clone();
        }
        let discovery = self.discovery.clone();
        let operations = self.operations.clone();
        // A search that panicked does not say "no editors are installed": the error shows and the lists keep waiting.
        let tools = cx
            .spawn(async move |cx| {
                match cx.background_spawn(crate::threading::caught(async move { discovery.discover() })).await {
                    Ok(tools) => tools,
                    Err(error) => {
                        operations.update(cx, |tracker, cx| {
                            tracker.report_error(error.operation_error(Some("Looking for editors")), cx)
                        });
                        futures::future::pending().await
                    }
                }
            })
            .boxed_local()
            .shared();
        *self.tools.borrow_mut() = Some(tools.clone());
        tools
    }

    /// Tests and screenshots: replaces the discovery result (for example one that never completes).
    pub fn set_tools(&self, tools: SharedFuture<ToolCatalog>) {
        *self.tools.borrow_mut() = Some(tools);
    }

    /// The discovery result, once it has completed.
    pub fn tools_catalog(&self) -> Option<ToolCatalog> {
        self.tools.borrow().as_ref().and_then(|tools| tools.peek().cloned())
    }

    /// Starts discovery early (at idle after startup) so Settings has its lists ready. C#: `Prewarm`.
    pub fn prewarm(&self, cx: &mut App) {
        drop(self.tools(cx));
    }

    /// The Git for settings work (remote reads, accounts): the open checkout's, else the app's engine. C#: `GitAsync`.
    pub fn git(&self, cx: &App) -> SharedFuture<Option<Git>> {
        ready_shared(Some(match self.shell.session(cx) {
            Some(session) => session.git,
            None => self.engine.clone(),
        }))
    }

    /// Whether the app's engine is the built-in one, which has no Git program to turn Git's file monitor and
    /// untracked-files cache on in: Speed up Git is then not offered anywhere (owner decision 3).
    pub fn engine_is_builtin(&self, cx: &App) -> bool {
        match self.shell.session(cx) {
            Some(session) => session.git.is_native(),
            None => self.engine.is_native(),
        }
    }

    /// The global Git identity (3 s limit; `None` when unset or unreadable), read once per Git. C#:
    /// `GlobalIdentityAsync`.
    pub fn global_identity(&self, cx: &mut App) -> SharedFuture<Option<GitIdentity>> {
        if let Some(read) = &*self.global_identity.borrow() {
            return read.clone();
        }
        let git = self.git(cx);
        let read = cx
            .spawn(async move |cx| {
                let git = git.await?;
                let job =
                    cx.background_spawn(crate::threading::guarded_read(async move { git.configured_identity(None) }));
                let limit = cx.background_executor().timer(Self::GLOBAL_IDENTITY_LIMIT);
                match futures::future::select(job, limit).await {
                    futures::future::Either::Left((Ok(identity), _)) if identity.is_complete() => {
                        Some(GitIdentity::from(identity))
                    }
                    _ => None,
                }
            })
            .boxed_local()
            .shared();
        *self.global_identity.borrow_mut() = Some(read.clone());
        read
    }

    /// New authentication fields bound to this machine's discovery and the Git in use. C#:
    /// `CreateAuthenticationFields`.
    pub fn create_authentication_fields(&self, cx: &mut App) -> Entity<AuthenticationFields> {
        let discovery = self.discovery.clone();
        let files = self.platform.files.clone();
        cx.new(|_| AuthenticationFields::new(discovery, Some(files)))
    }

    /// Raises `DiagnosticsCopied`: Copy diagnostics put its text on the clipboard.
    pub fn diagnostics_copied(&self, cx: &mut App) {
        self.diagnostics.update(cx, |_, cx| cx.emit(DiagnosticsCopied));
    }
}
