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
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt as _;
use futures::future::{LocalBoxFuture, Shared};
use gpui::{App, AppContext as _, Entity, EventEmitter};
use sgd_core::{Cancel, Git, GitSpeedUpState, RepositoryLocation};

use super::authentication_fields::GitPathFn;
use super::{
    AuthenticationFields, GitIdentity, SavedGitDiscovery, SettingsStore, UpdateCheck, remote_authentication::*,
};
use crate::dialogs::DialogService;
use crate::operations::OperationTracker;
use crate::platform::{OsFamily, PlatformServices, ToolCatalog, ToolDiscovery};
use crate::threading::Clock;

/// A read several parties wait for (C#: a `Task` field awaited twice).
pub type SharedFuture<T> = Shared<LocalBoxFuture<'static, T>>;

/// A read cached for the Git path it was made for.
type CachedRead<T> = Rc<RefCell<Option<(Option<String>, SharedFuture<T>)>>>;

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

    /// Settings changed the Git executable: reopen the checkout with it (C#: `UseGit`; the host's `SavedGitDiscovery`
    /// is told by the caller of this, as in `SettingsFeature.UseGit`).
    fn use_git(&self, path: Option<String>, cx: &mut App);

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
    pub saved_git: Arc<SavedGitDiscovery>,
    pub shell: Rc<dyn SettingsShell>,
    pub speed_up_read: Arc<dyn SpeedUpRead>,
    pub diagnostics: Entity<DiagnosticsSignal>,
    tools: Rc<RefCell<Option<SharedFuture<ToolCatalog>>>>,
    git_instance: CachedRead<Option<Git>>,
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
        saved_git: Arc<SavedGitDiscovery>,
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
            saved_git,
            shell,
            speed_up_read: Arc::new(CoreSpeedUpRead),
            diagnostics: cx.new(|_| DiagnosticsSignal),
            tools: Rc::new(RefCell::new(None)),
            git_instance: Rc::new(RefCell::new(None)),
            global_identity: Rc::new(RefCell::new(None)),
        }
    }

    pub fn os(&self) -> OsFamily {
        self.discovery.probe().os()
    }

    /// The Git executable in use (saved in Settings, else discovered); `None` until discovery ran or when none
    /// exists. C#: `GitPath`.
    pub fn git_path(&self, cx: &App) -> Option<String> {
        self.saved_git
            .current()
            .or_else(|| self.settings.read(cx).current().git_path.clone().filter(|path| !path.trim().is_empty()))
    }

    /// Installed Git and editors, discovered once per session on a worker. C#: `Tools`.
    pub fn tools(&self, cx: &mut App) -> SharedFuture<ToolCatalog> {
        if let Some(tools) = &*self.tools.borrow() {
            return tools.clone();
        }
        let discovery = self.discovery.clone();
        let tools = cx.background_spawn(async move { discovery.discover() }).boxed_local().shared();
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

    /// A Git instance for settings work (remote reads, GCM): the open checkout's, or one for `git_path`.
    /// C#: `GitAsync`.
    pub fn git(&self, cx: &mut App) -> SharedFuture<Option<Git>> {
        if let Some(session) = self.shell.session(cx) {
            return ready_shared(Some(session.git));
        }
        let path = self.git_path(cx);
        if let Some((cached, git)) = &*self.git_instance.borrow()
            && *cached == path
        {
            return git.clone();
        }
        let saved = self.saved_git.clone();
        let wanted = path.clone();
        let created = cx
            .background_spawn(async move {
                use crate::platform::GitDiscovery as _;
                let found = wanted.or_else(|| saved.find_git());
                found
                    .filter(|executable| Path::new(executable).is_file())
                    .map(|executable| Git::with_executable(executable.into()))
            })
            .boxed_local()
            .shared();
        *self.git_instance.borrow_mut() = Some((path, created.clone()));
        created
    }

    /// The global Git identity (3 s limit; `None` when unset or unreadable), read once per Git. C#:
    /// `GlobalIdentityAsync`.
    pub fn global_identity(&self, cx: &mut App) -> SharedFuture<Option<GitIdentity>> {
        let path = self.git_path(cx);
        if let Some((cached, read)) = &*self.global_identity.borrow()
            && *cached == path
        {
            return read.clone();
        }
        let git = self.git(cx);
        let read = cx
            .spawn(async move |cx| {
                let git = git.await?;
                let job = cx.background_spawn(async move { git.configured_identity(None) });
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
        *self.global_identity.borrow_mut() = Some((path, read.clone()));
        read
    }

    /// The Git the host made for itself (no checkout open) stops its helpers; the next `git` makes another. Call
    /// when Settings changed the Git executable (C#: `UseGit` resets both caches) and on exit.
    pub fn forget_git(&self) {
        *self.git_instance.borrow_mut() = None;
        *self.global_identity.borrow_mut() = None;
    }

    /// New authentication fields bound to this machine's discovery and the Git in use. C#:
    /// `CreateAuthenticationFields`.
    pub fn create_authentication_fields(&self, cx: &mut App) -> Entity<AuthenticationFields> {
        let host = self.clone();
        let git_path: GitPathFn = Rc::new(move |cx| host.git_path(cx));
        let discovery = self.discovery.clone();
        let files = self.platform.files.clone();
        cx.new(|_| AuthenticationFields::new(discovery, git_path, Some(files)))
    }

    /// Settings changed the Git executable: this host's caches for the old Git are dropped, the saved discovery
    /// follows and the shell reopens the checkout. C#: `SettingsFeature.UseGit`.
    pub fn use_git(&self, path: Option<String>, cx: &mut App) {
        self.saved_git.use_git(path.clone());
        self.forget_git();
        self.shell.use_git(path, cx);
    }

    /// Raises `DiagnosticsCopied`: Copy diagnostics put its text on the clipboard.
    pub fn diagnostics_copied(&self, cx: &mut App) {
        self.diagnostics.update(cx, |_, cx| cx.emit(DiagnosticsCopied));
    }

    /// What a caller needs to name the route a remote command takes (C#: `TransportRoute.For(git, GitPath, ...)`).
    pub fn route(
        &self,
        git: &Git,
        authentication: Option<&super::GitAuthentication>,
        cx: &App,
    ) -> anyhow::Result<TransportRoute> {
        TransportRoute::for_session(git, self.git_path(cx).as_deref(), authentication, self.os())
    }
}
