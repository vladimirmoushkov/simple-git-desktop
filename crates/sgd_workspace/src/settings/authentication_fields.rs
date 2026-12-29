//! Port of `Settings/AuthenticationFieldsViewModel.cs`: the authentication fields of a remote (R32's
//! `RemoteAuthenticationFields`), reusable in Repository settings and the clone dialog: the mode, the private key file
//! and what was found for the mode (the SSH agent). The built-in engine needs no SSH client program, so there is no
//! client field. The host sets the
//! URL as it changes and reads `value` and `validation_error`. Discovery and file checks run on workers; results
//! apply on the UI thread, latest wins.
//!
//! The clone dialog has them as a field of its form (`FieldKind::Authentication`): it sets the URL on every change,
//! includes `validation_error` in its `FormModel::validate` and runs `check` when it is accepted.
//!
//! Deviations: C# raises `PropertyChanged` for `ValidationError` and `UsesHttpsAccount`; here every change calls
//! `cx.notify()`, which an owner observes (`cx.observe`), and `AuthenticationFieldsChanged` is the C# `Changed`
//! event (mode or path changed: the owner re-validates).

use std::rc::Rc;
use std::sync::Arc;

use gpui::{AppContext as _, Context, EventEmitter, Task};
use sgd_core::Cancel;

use super::remote_authentication::{AuthenticationMode, AuthenticationRules, RemoteUrls};
use super::{GitAuthentication, GitAuthenticationKind};
use crate::operations::OperationError;
use crate::platform::{
    AgentStatus, FileFilter, FilePicker, KnownFolder, OsFamily, OsPaths, SystemProbe, ToolDiscovery,
};

/// Raised when the mode or a path changes (the host re-validates). C#: `Changed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthenticationFieldsChanged;

/// C#: `AuthenticationFieldsViewModel`.
pub struct AuthenticationFields {
    discovery: Arc<ToolDiscovery>,
    files: Option<Rc<dyn FilePicker>>,
    modes: Vec<AuthenticationMode>,
    mode: AuthenticationMode,
    previous: GitAuthenticationKind,
    key_path: String,
    url: String,
    /// The address for which the Git settings switch saved sign-ins off (set by the host).
    asks_for: Option<String>,
    /// In the clone dialog: see `for_clone`.
    is_for_clone: bool,
    detection_text: Option<String>,
    detection_ok: bool,
    is_detecting: bool,
    path_problem: Option<String>,
    /// Why Browse could not show a dialog; gone with the next change of the key path or the mode.
    picker_error: Option<String>,
    is_enabled: bool,
    restoring: bool,
    detection_generation: u64,
    detection_task: Task<()>,
    path_generation: u64,
    path_task: Task<()>,
    pick_task: Task<()>,
}

impl EventEmitter<AuthenticationFieldsChanged> for AuthenticationFields {}

impl AuthenticationFields {
    pub fn new(discovery: Arc<ToolDiscovery>, files: Option<Rc<dyn FilePicker>>) -> Self {
        let modes = AuthenticationMode::for_os(discovery.probe().os());
        Self {
            discovery,
            files,
            modes,
            mode: AuthenticationMode::GIT_DEFAULTS,
            previous: GitAuthenticationKind::GitDefaults,
            key_path: String::new(),
            url: String::new(),
            asks_for: None,
            is_for_clone: false,
            detection_text: None,
            detection_ok: false,
            is_detecting: false,
            path_problem: None,
            picker_error: None,
            is_enabled: true,
            restoring: false,
            detection_generation: 0,
            detection_task: Task::ready(()),
            path_generation: 0,
            path_task: Task::ready(()),
            pick_task: Task::ready(()),
        }
    }

    /// For the clone dialog, whose sentences under the mode differ in two: it has no field for the account, so the address
    /// takes it, and it does not read what the Git settings say about saved sign-ins for the address that is typed.
    pub fn for_clone(mut self) -> Self {
        self.is_for_clone = true;
        self
    }

    pub fn modes(&self) -> &[AuthenticationMode] {
        &self.modes
    }

    pub fn mode(&self) -> AuthenticationMode {
        self.mode
    }

    /// The mode drop-down's choice. Ignored for a mode this OS does not offer.
    pub fn set_mode(&mut self, mode: AuthenticationMode, cx: &mut Context<Self>) {
        if self.mode == mode || !self.modes.contains(&mode) {
            return;
        }
        self.mode = mode;
        self.on_mode_changed(cx);
    }

    pub fn key_path(&self) -> &str {
        &self.key_path
    }

    pub fn set_key_path(&mut self, path: impl Into<String>, cx: &mut Context<Self>) {
        let path = path.into();
        if self.key_path != path {
            self.key_path = path;
            self.on_path_changed(cx);
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// The remote URL the mode must fit (set by the host).
    pub fn set_url(&mut self, url: impl Into<String>, cx: &mut Context<Self>) {
        let url = url.into();
        if self.url != url {
            self.url = url;
            cx.notify();
        }
    }

    /// The address for which the Git settings switch saved sign-ins off, if there is one: "Automatic" uses none there.
    pub fn set_asks_for(&mut self, url: Option<String>, cx: &mut Context<Self>) {
        if self.asks_for != url {
            self.asks_for = url;
            cx.notify();
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.is_enabled
    }

    pub fn set_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.is_enabled != enabled {
            self.is_enabled = enabled;
            cx.notify();
        }
    }

    pub fn show_key(&self) -> bool {
        self.mode.kind == GitAuthenticationKind::OpenSshKey
    }

    pub fn mode_description(&self) -> &'static str {
        if self.mode == AuthenticationMode::GIT_DEFAULTS && self.asks_for.as_ref() == Some(&self.url) {
            return "Uses your SSH configuration, your SSH agent and default keys. Asks when it needs something.";
        }
        match self.mode.kind {
            GitAuthenticationKind::GitDefaults if self.is_for_clone => {
                "Uses your SSH configuration, your SSH agent and default keys, and the sign-in saved for the server, unless your Git settings switch saved sign-ins off. Asks when it needs something."
            }
            GitAuthenticationKind::HttpsGcm if self.is_for_clone => {
                "Put the account name in the address, such as https://name@example.com/team/project.git."
            }
            _ => self.mode.description,
        }
    }

    /// The HTTPS account field applies (Git defaults or GCM with an HTTPS URL).
    pub fn uses_https_account(&self) -> bool {
        matches!(self.mode.kind, GitAuthenticationKind::GitDefaults | GitAuthenticationKind::HttpsGcm)
            && RemoteUrls::is_https(&self.url)
    }

    /// What was found for this mode ("The Windows OpenSSH Authentication Agent service is running.").
    pub fn detection_text(&self) -> Option<&str> {
        self.detection_text.as_deref()
    }

    pub fn has_detection(&self) -> bool {
        self.detection_text.as_ref().is_some_and(|text| !text.is_empty())
    }

    pub fn detection_ok(&self) -> bool {
        self.detection_ok
    }

    pub fn is_detecting(&self) -> bool {
        self.is_detecting
    }

    /// `None` for Automatic; otherwise the mode with only the path it uses.
    pub fn value(&self) -> Option<GitAuthentication> {
        let kind = self.mode.kind;
        match kind {
            GitAuthenticationKind::GitDefaults => None,
            GitAuthenticationKind::OpenSshKey => {
                Some(GitAuthentication { kind, client_path: None, key_path: Some(self.key_path.trim().to_string()) })
            }
            _ => Some(GitAuthentication { kind, client_path: None, key_path: None }),
        }
    }

    /// The mode does not fit the URL, or a path is missing or does not exist (checked on a worker).
    pub fn validation_error(&self) -> Option<String> {
        let url = self.url.trim();
        if self.mode.kind == GitAuthenticationKind::HttpsGcm && !url.is_empty() && !RemoteUrls::is_https(url) {
            return Some("Choose an HTTPS URL to sign in with an account name.".into());
        }
        if self.is_ssh_mode() && !url.is_empty() && !RemoteUrls::is_ssh(url) {
            return Some("Choose an SSH URL for this authentication method.".into());
        }
        if self.show_key() && self.key_path.trim().is_empty() {
            return Some("Choose the private key file.".into());
        }
        self.path_problem.clone()
    }

    fn is_ssh_mode(&self) -> bool {
        matches!(self.mode.kind, GitAuthenticationKind::OpenSshKey | GitAuthenticationKind::OpenSshAgent)
    }

    pub fn key_error(&self) -> Option<String> {
        let problem = self.path_problem.clone().filter(|problem| problem.contains("key"));
        self.picker_error.clone().or(problem).filter(|_| self.show_key())
    }

    /// `validation_error`, unless the line under the key already says it (the line under all the fields).
    pub fn shown_problem(&self) -> Option<String> {
        self.validation_error().filter(|problem| self.key_error().as_ref() != Some(problem))
    }

    /// Shows a saved mode without auto-filling or clearing anything.
    pub fn set_value(&mut self, authentication: Option<&GitAuthentication>, cx: &mut Context<Self>) {
        self.restoring = true;
        // A choice an older version saved shows as the nearest mode (Pageant is the agent); its client path is ignored.
        let kind = authentication.map_or(GitAuthenticationKind::GitDefaults, |a| a.kind);
        self.mode = AuthenticationMode::of(kind);
        self.key_path = authentication.and_then(|a| a.key_path.clone()).unwrap_or_default();
        self.previous = self.mode.kind;
        self.restoring = false;
        cx.notify();
        self.detect(cx);
        self.check_paths(cx);
    }

    /// Re-checks the paths on a worker and resolves to the first problem (call before saving). Resolves to `Err`
    /// (cancelled) when `cancel` was cancelled meanwhile. C#: `CheckAsync`.
    pub fn check(&mut self, cancel: &Cancel, cx: &mut Context<Self>) -> Task<anyhow::Result<Option<String>>> {
        let value = self.value();
        let url = self.url.trim().to_string();
        let probe = self.discovery.probe().clone();
        let cancel = cancel.clone();
        let job = cx.background_spawn(crate::threading::caught(async move {
            let paths = value.as_ref().and_then(|value| path_problem(value, probe.as_ref()));
            let full =
                if url.is_empty() { None } else { AuthenticationRules::problem(value.as_ref(), &url, probe.as_ref()) };
            (paths, full)
        }));
        cx.spawn(async move |this, cx| {
            // A check that panicked does not say "no problem": the error goes to the caller, which does not save.
            let (paths, full) = job.await?;
            if cancel.is_cancelled() {
                return Err(anyhow::Error::new(sgd_core::Cancelled));
            }
            this.update(cx, |this, cx| {
                this.path_generation += 1;
                this.path_task = Task::ready(());
                this.set_path_problem(paths, cx);
                Ok(this.validation_error().or(full))
            })?
        })
    }

    /// Picks the private key file (C#: `BrowseKeyAsync`).
    pub fn browse_key(&mut self, cx: &mut Context<Self>) {
        let Some(files) = self.files.clone() else { return };
        let os = self.discovery.probe().os();
        let start =
            if self.key_path.is_empty() { self.default_key_folder() } else { OsPaths::parent(os, &self.key_path) };
        let filters = [FileFilter::new("Key files", &["*"])];
        self.picker_error = None;
        cx.notify();
        let pick = files.pick_file("Choose the private key file", start.as_deref(), &filters, cx);
        self.pick_task = cx.spawn(async move |this, cx| match pick.await {
            Ok(Some(picked)) => {
                let _ = this.update(cx, |this, cx| this.set_key_path(picked, cx));
            }
            Ok(None) => {}
            Err(error) => {
                log::warn!("the file dialog failed: {error:#}");
                let _ = this.update(cx, |this, cx| {
                    this.picker_error = Some(error.to_string());
                    cx.notify();
                });
            }
        });
    }

    fn default_key_folder(&self) -> Option<String> {
        let probe = self.discovery.probe();
        let home = probe.folder(KnownFolder::Home);
        if home.is_empty() { None } else { Some(OsPaths::join(probe.os(), &[&home, ".ssh"])) }
    }

    fn on_mode_changed(&mut self, cx: &mut Context<Self>) {
        if self.restoring {
            return;
        }
        self.previous = self.mode.kind;
        self.path_problem = None;
        self.picker_error = None;
        cx.notify();
        self.detect(cx);
        self.check_paths(cx);
        cx.emit(AuthenticationFieldsChanged);
    }

    fn on_path_changed(&mut self, cx: &mut Context<Self>) {
        if self.restoring {
            return;
        }
        self.picker_error = None;
        self.check_paths(cx);
        cx.notify();
        cx.emit(AuthenticationFieldsChanged);
    }

    /// Describes the agent for the mode, on a worker.
    fn detect(&mut self, cx: &mut Context<Self>) {
        self.detection_generation += 1;
        let generation = self.detection_generation;
        let kind = self.mode.kind;
        if kind != GitAuthenticationKind::OpenSshAgent {
            self.detection_text = None;
            self.is_detecting = false;
            self.detection_task = Task::ready(());
            cx.notify();
            return;
        }
        self.is_detecting = true;
        let discovery = self.discovery.clone();
        let job = cx.background_spawn(crate::threading::caught(async move { agent_status(&discovery) }));
        self.detection_task = cx.spawn(async move |this, cx| {
            let status = job.await;
            let _ = this.update(cx, |this, cx| {
                if generation != this.detection_generation || this.mode.kind != kind {
                    return;
                }
                this.is_detecting = false;
                // A check that panicked does not say an agent is there or is not there: it says it could not look.
                let (text, available) = match status {
                    Ok(status) => (status.description, status.available),
                    Err(error) => (OperationError::headline(&error.to_string()), false),
                };
                this.detection_text = Some(text).filter(|text| !text.is_empty());
                this.detection_ok = available;
                cx.notify();
            });
        });
        cx.notify();
    }

    fn check_paths(&mut self, cx: &mut Context<Self>) {
        self.path_generation += 1;
        let generation = self.path_generation;
        let value = self.value();
        let probe = self.discovery.probe().clone();
        let Some(value) = value.filter(|value| value.kind != GitAuthenticationKind::HttpsGcm) else {
            self.path_task = Task::ready(());
            self.set_path_problem(None, cx);
            return;
        };
        let job = cx.background_spawn(crate::threading::caught(async move { path_problem(&value, probe.as_ref()) }));
        self.path_task = cx.spawn(async move |this, cx| {
            let problem = job.await;
            let _ = this.update(cx, |this, cx| {
                if generation == this.path_generation {
                    // A check that panicked is a problem with the paths, not "no problem".
                    let problem = problem.unwrap_or_else(|error| Some(OperationError::headline(&error.to_string())));
                    this.set_path_problem(problem, cx);
                }
            });
        });
    }

    fn set_path_problem(&mut self, problem: Option<String>, cx: &mut Context<Self>) {
        if self.path_problem != problem {
            self.path_problem = problem;
            cx.notify();
        }
    }
}

/// What the OS says about the agents: the OpenSSH agent, and Pageant on Windows. Blocking file checks.
fn agent_status(discovery: &ToolDiscovery) -> AgentStatus {
    let open_ssh = discovery.open_ssh_agent();
    if discovery.probe().os() != OsFamily::Windows {
        return open_ssh;
    }
    let pageant = discovery.pageant();
    let description = [open_ssh.description.as_str(), pageant.description.as_str()]
        .iter()
        .filter(|text| !text.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    AgentStatus { available: open_ssh.available || pageant.available, description }
}

/// The first problem with the paths a mode uses. C#: `PathProblem`.
fn path_problem(value: &GitAuthentication, probe: &dyn SystemProbe) -> Option<String> {
    if value.kind != GitAuthenticationKind::OpenSshKey {
        return None;
    }
    let key = value.key_path.as_deref();
    if value.kind == GitAuthenticationKind::OpenSshKey
        && key.is_some_and(|path| !path.trim().is_empty())
        && !(OsPaths::is_absolute(probe.os(), key) && key.is_some_and(|key| probe.file_exists(key)))
    {
        return Some("Choose an existing private key file.".into());
    }
    None
}
