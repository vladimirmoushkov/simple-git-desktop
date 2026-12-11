//! Port of `Settings/AuthenticationFieldsViewModel.cs`: the authentication fields of a remote (R32's
//! `RemoteAuthenticationFields`), reusable in Repository settings and the clone dialog: mode, SSH client, private key
//! file, and what was detected for the mode (Git Credential Manager, the OpenSSH agent, Pageant). The host sets the
//! URL as it changes and reads `value` and `validation_error`. Discovery and file checks run on workers; results
//! apply on the UI thread, latest wins.
//!
//! Embedding (clone dialog): `let auth = host.create_authentication_fields(cx);` render it, call
//! `auth.update(cx, |a, cx| a.set_url(text, cx))` on every change of the URL, include `validation_error` in the
//! dialog's `FormModel::validate`, run `check` in `on_accepting`, and after the clone
//! `RemoteAuthenticationStore::save(&settings, common_directory, "origin", value.as_ref(), cx)`.
//!
//! Deviations: C# raises `PropertyChanged` for `ValidationError` and `UsesHttpsAccount`; here every change calls
//! `cx.notify()`, which an owner observes (`cx.observe`), and `AuthenticationFieldsChanged` is the C# `Changed`
//! event (mode or path changed: the owner re-validates).

use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, AppContext as _, Context, EventEmitter, Task};
use sgd_core::Cancel;

use super::remote_authentication::{AuthenticationMode, AuthenticationRules, RemoteUrls};
use super::{GitAuthentication, GitAuthenticationKind};
use crate::platform::{
    AgentStatus, FileFilter, FilePicker, KnownFolder, OsFamily, OsPaths, SshClientKind, SystemProbe, ToolDiscovery,
};

/// Reads the Git executable in use (a closure over the host).
pub type GitPathFn = Rc<dyn Fn(&App) -> Option<String>>;

/// Raised when the mode or a path changes (the host re-validates). C#: `Changed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthenticationFieldsChanged;

/// C#: `AuthenticationFieldsViewModel`.
pub struct AuthenticationFields {
    discovery: Arc<ToolDiscovery>,
    git_path: GitPathFn,
    files: Option<Rc<dyn FilePicker>>,
    modes: Vec<AuthenticationMode>,
    mode: AuthenticationMode,
    previous: GitAuthenticationKind,
    client_path: String,
    key_path: String,
    url: String,
    detection_text: Option<String>,
    detection_ok: bool,
    is_detecting: bool,
    path_problem: Option<String>,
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
    pub fn new(discovery: Arc<ToolDiscovery>, git_path: GitPathFn, files: Option<Rc<dyn FilePicker>>) -> Self {
        let modes = AuthenticationMode::for_os(discovery.probe().os());
        Self {
            discovery,
            git_path,
            files,
            modes,
            mode: AuthenticationMode::GIT_DEFAULTS,
            previous: GitAuthenticationKind::GitDefaults,
            client_path: String::new(),
            key_path: String::new(),
            url: String::new(),
            detection_text: None,
            detection_ok: false,
            is_detecting: false,
            path_problem: None,
            is_enabled: true,
            restoring: false,
            detection_generation: 0,
            detection_task: Task::ready(()),
            path_generation: 0,
            path_task: Task::ready(()),
            pick_task: Task::ready(()),
        }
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

    pub fn client_path(&self) -> &str {
        &self.client_path
    }

    pub fn set_client_path(&mut self, path: impl Into<String>, cx: &mut Context<Self>) {
        let path = path.into();
        if self.client_path != path {
            self.client_path = path;
            self.on_path_changed(cx);
        }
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

    pub fn is_enabled(&self) -> bool {
        self.is_enabled
    }

    pub fn set_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.is_enabled != enabled {
            self.is_enabled = enabled;
            cx.notify();
        }
    }

    pub fn show_client(&self) -> bool {
        matches!(
            self.mode.kind,
            GitAuthenticationKind::OpenSshKey | GitAuthenticationKind::OpenSshAgent | GitAuthenticationKind::Pageant
        )
    }

    pub fn show_key(&self) -> bool {
        self.mode.kind == GitAuthenticationKind::OpenSshKey
    }

    pub fn client_label(&self) -> &'static str {
        if self.mode.kind == GitAuthenticationKind::Pageant { "Plink client" } else { "SSH client" }
    }

    pub fn mode_description(&self) -> &'static str {
        self.mode.description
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

    /// `None` for Git defaults; otherwise the mode with only the paths it uses.
    pub fn value(&self) -> Option<GitAuthentication> {
        let kind = self.mode.kind;
        match kind {
            GitAuthenticationKind::GitDefaults => None,
            GitAuthenticationKind::HttpsGcm => Some(GitAuthentication { kind, client_path: None, key_path: None }),
            GitAuthenticationKind::OpenSshKey => Some(GitAuthentication {
                kind,
                client_path: Some(self.client_path.trim().to_string()),
                key_path: Some(self.key_path.trim().to_string()),
            }),
            _ => {
                Some(GitAuthentication { kind, client_path: Some(self.client_path.trim().to_string()), key_path: None })
            }
        }
    }

    /// The mode does not fit the URL, or a path is missing or does not exist (checked on a worker).
    pub fn validation_error(&self) -> Option<String> {
        let url = self.url.trim();
        if self.mode.kind == GitAuthenticationKind::HttpsGcm && !url.is_empty() && !RemoteUrls::is_https(url) {
            return Some("Choose an HTTPS URL for Git Credential Manager.".into());
        }
        if self.show_client() && !url.is_empty() && !RemoteUrls::is_ssh(url) {
            return Some("Choose an SSH URL for this authentication method.".into());
        }
        if self.show_client() && self.client_path.trim().is_empty() {
            return Some(format!("Choose the {}.", self.client_label().to_lowercase()));
        }
        if self.show_key() && self.key_path.trim().is_empty() {
            return Some("Choose the private key file.".into());
        }
        self.path_problem.clone()
    }

    pub fn client_error(&self) -> Option<String> {
        self.path_problem.clone().filter(|problem| self.show_client() && problem.contains("client"))
    }

    pub fn key_error(&self) -> Option<String> {
        self.path_problem.clone().filter(|problem| self.show_key() && problem.contains("key"))
    }

    /// Shows a saved mode without auto-filling or clearing anything.
    pub fn set_value(&mut self, authentication: Option<&GitAuthentication>, cx: &mut Context<Self>) {
        self.restoring = true;
        let kind = authentication.map_or(GitAuthenticationKind::GitDefaults, |a| a.kind);
        self.mode =
            self.modes.iter().copied().find(|mode| mode.kind == kind).unwrap_or(AuthenticationMode::GIT_DEFAULTS);
        self.client_path = authentication.and_then(|a| a.client_path.clone()).unwrap_or_default();
        self.key_path = authentication.and_then(|a| a.key_path.clone()).unwrap_or_default();
        self.previous = self.mode.kind;
        self.restoring = false;
        cx.notify();
        self.detect(false, cx);
        self.check_paths(cx);
    }

    /// Re-checks the paths on a worker and resolves to the first problem (call before saving). Resolves to `Err`
    /// (cancelled) when `cancel` was cancelled meanwhile. C#: `CheckAsync`.
    pub fn check(&mut self, cancel: &Cancel, cx: &mut Context<Self>) -> Task<anyhow::Result<Option<String>>> {
        let value = self.value();
        let url = self.url.trim().to_string();
        let probe = self.discovery.probe().clone();
        let cancel = cancel.clone();
        let job = cx.background_spawn(async move {
            let paths = value.as_ref().and_then(|value| path_problem(value, probe.as_ref()));
            let full =
                if url.is_empty() { None } else { AuthenticationRules::problem(value.as_ref(), &url, probe.as_ref()) };
            (paths, full)
        });
        cx.spawn(async move |this, cx| {
            let (paths, full) = job.await;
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

    /// Picks the SSH client with the file picker (C#: `BrowseClientAsync`).
    pub fn browse_client(&mut self, cx: &mut Context<Self>) {
        let Some(files) = self.files.clone() else { return };
        let os = self.discovery.probe().os();
        let filters = if os == OsFamily::Windows {
            vec![FileFilter::new(
                if self.mode.kind == GitAuthenticationKind::Pageant {
                    "Plink (plink.exe)"
                } else {
                    "SSH client (*.exe)"
                },
                &["*.exe"],
            )]
        } else {
            Vec::new()
        };
        let start = if self.client_path.is_empty() { None } else { OsPaths::parent(os, &self.client_path) };
        let title = format!("Choose the {}", self.client_label().to_lowercase());
        let pick = files.pick_file(&title, start.as_deref(), &filters, cx);
        self.pick_task = cx.spawn(async move |this, cx| {
            if let Ok(Some(picked)) = pick.await {
                let _ = this.update(cx, |this, cx| this.set_client_path(picked, cx));
            }
        });
    }

    /// Picks the private key file (C#: `BrowseKeyAsync`).
    pub fn browse_key(&mut self, cx: &mut Context<Self>) {
        let Some(files) = self.files.clone() else { return };
        let os = self.discovery.probe().os();
        let start =
            if self.key_path.is_empty() { self.default_key_folder() } else { OsPaths::parent(os, &self.key_path) };
        let filters = [FileFilter::new("Key files", &["*"])];
        let pick = files.pick_file("Choose the private key file", start.as_deref(), &filters, cx);
        self.pick_task = cx.spawn(async move |this, cx| {
            if let Ok(Some(picked)) = pick.await {
                let _ = this.update(cx, |this, cx| this.set_key_path(picked, cx));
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
        let kind = self.mode.kind;
        // R32: switching to or from Pageant clears the client path (Plink and OpenSSH clients are not interchangeable).
        if (kind == GitAuthenticationKind::Pageant) != (self.previous == GitAuthenticationKind::Pageant)
            && !self.client_path.is_empty()
        {
            self.client_path.clear();
        }
        self.previous = kind;
        self.path_problem = None;
        cx.notify();
        self.detect(true, cx);
        self.check_paths(cx);
        cx.emit(AuthenticationFieldsChanged);
    }

    fn on_path_changed(&mut self, cx: &mut Context<Self>) {
        if self.restoring {
            return;
        }
        self.check_paths(cx);
        cx.notify();
        cx.emit(AuthenticationFieldsChanged);
    }

    /// Finds the client (auto-filling an empty field) and describes the agent, Pageant or GCM, on a worker.
    fn detect(&mut self, autofill: bool, cx: &mut Context<Self>) {
        self.detection_generation += 1;
        let generation = self.detection_generation;
        let kind = self.mode.kind;
        let git_path = (self.git_path)(cx);
        if kind == GitAuthenticationKind::GitDefaults {
            self.detection_text = None;
            self.is_detecting = false;
            self.detection_task = Task::ready(());
            cx.notify();
            return;
        }
        self.is_detecting = true;
        let discovery = self.discovery.clone();
        let job = cx.background_spawn(async move { detect_for(&discovery, kind, git_path.as_deref()) });
        self.detection_task = cx.spawn(async move |this, cx| {
            let (client, status) = job.await;
            let _ = this.update(cx, |this, cx| {
                if generation != this.detection_generation || this.mode.kind != kind {
                    return;
                }
                this.is_detecting = false;
                this.detection_text = Some(status.description).filter(|text| !text.is_empty());
                this.detection_ok = status.available;
                if autofill
                    && let Some(client) = client
                    && this.client_path.is_empty()
                    && this.show_client()
                {
                    this.set_client_path(client, cx);
                }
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
        let job = cx.background_spawn(async move { path_problem(&value, probe.as_ref()) });
        self.path_task = cx.spawn(async move |this, cx| {
            let problem = job.await;
            let _ = this.update(cx, |this, cx| {
                if generation == this.path_generation {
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

/// The client found for the mode and what the OS says about its agent or manager. Blocking file checks.
fn detect_for(
    discovery: &ToolDiscovery,
    kind: GitAuthenticationKind,
    git_path: Option<&str>,
) -> (Option<String>, AgentStatus) {
    let mut client: Option<String> = None;
    let mut status = match kind {
        GitAuthenticationKind::HttpsGcm => {
            let manager = discovery.credential_manager(git_path);
            AgentStatus { available: manager.available(), description: manager.description }
        }
        GitAuthenticationKind::Pageant => {
            client = discovery.ssh_clients(SshClientKind::Plink, git_path).into_iter().next();
            discovery.pageant()
        }
        GitAuthenticationKind::OpenSshAgent => {
            client = discovery.ssh_clients(SshClientKind::OpenSsh, git_path).into_iter().next();
            discovery.open_ssh_agent()
        }
        _ => {
            client = discovery.ssh_clients(SshClientKind::OpenSsh, git_path).into_iter().next();
            AgentStatus {
                available: true,
                description: if client.is_none() { "No OpenSSH client was found.".into() } else { String::new() },
            }
        }
    };
    if client.is_none() && kind != GitAuthenticationKind::HttpsGcm {
        let lead = if kind == GitAuthenticationKind::Pageant {
            "Plink was not found. Install PuTTY (or PuTTY-CAC for a YubiKey) or choose plink.exe."
        } else {
            "No OpenSSH client was found. Choose the ssh program."
        };
        let tail = if !status.description.is_empty() && kind != GitAuthenticationKind::OpenSshKey {
            format!(" {}", status.description)
        } else {
            String::new()
        };
        status = AgentStatus { available: false, description: format!("{lead}{tail}") };
    }
    (client, status)
}

/// The first problem with the paths a mode uses. C#: `PathProblem`.
fn path_problem(value: &GitAuthentication, probe: &dyn SystemProbe) -> Option<String> {
    if matches!(value.kind, GitAuthenticationKind::HttpsGcm | GitAuthenticationKind::GitDefaults) {
        return None;
    }
    let client = value.client_path.as_deref();
    if client.is_some_and(|path| !path.trim().is_empty()) && !AuthenticationRules::is_client(client, probe) {
        return Some("Choose an installed SSH client executable.".into());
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
