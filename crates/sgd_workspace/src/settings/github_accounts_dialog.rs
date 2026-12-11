//! Port of `Settings/GitHubAccountsDialog.cs`: GitHub accounts through Git Credential Manager (R32's
//! `AccountsWindow`). It first checks for GCM (and says so when it is missing), lists the saved github.com accounts,
//! signs in through the browser and forgets an account after a confirmation that names the account and says the
//! sign-in is shared with every Git tool that uses GCM. Signing in runs as a tracked operation ("Waiting for
//! sign-in…") with Cancel, in the dialog and in the status row; the window stays usable. Closing the dialog cancels
//! whatever it started.
//!
//! Deviations: C# catches the exceptions `OperationTracker.IsReportable` names; every error that is not a
//! cancellation is reportable here. `forget` takes the dialog's entity (it shows a confirmation over the dialog).

use std::sync::Arc;

use gpui::{App, AsyncApp, Context, Entity, EventEmitter, Task, WeakEntity};
use sgd_core::{Cancel, Git, GitError, is_cancelled};

use super::SettingsHost;
use crate::dialogs::{DialogEvent, DialogModel, DialogState, cancel_off_ui};
use crate::operations::OperationOptions;
use crate::platform::OsFamily;

/// What the accounts dialog needs from Git Credential Manager (a fake in tests and screenshots). Blocking: the
/// dialog calls it on a worker. C#: `IGitHubAccounts`.
pub trait GitHubAccounts: Send + Sync {
    /// GCM's version; fails when GCM is missing or Git cannot run it.
    fn version(&self, cancel: &Cancel) -> anyhow::Result<String>;
    fn list(&self, cancel: &Cancel) -> anyhow::Result<Vec<String>>;
    fn sign_in(&self, cancel: &Cancel) -> anyhow::Result<()>;
    fn forget(&self, account: &str) -> anyhow::Result<()>;
}

/// GCM through Git (`git credential-manager github …`, Core). C#: `GitCredentialManagerAccounts`.
pub struct GitCredentialManagerAccounts(pub Git);

impl GitHubAccounts for GitCredentialManagerAccounts {
    fn version(&self, cancel: &Cancel) -> anyhow::Result<String> {
        self.0.credential_manager_version(cancel)
    }

    fn list(&self, cancel: &Cancel) -> anyhow::Result<Vec<String>> {
        self.0.list_github_accounts(cancel)
    }

    fn sign_in(&self, cancel: &Cancel) -> anyhow::Result<()> {
        self.0.sign_in_to_github(cancel)
    }

    fn forget(&self, account: &str) -> anyhow::Result<()> {
        self.0.forget_github_account(account)
    }
}

/// C#: `GitHubAccountsDialog`.
pub struct GitHubAccountsDialog {
    state: DialogState,
    host: SettingsHost,
    lifetime: Cancel,
    sign_in_cancel: Option<Cancel>,
    accounts: Vec<String>,
    selected: Option<String>,
    is_available: bool,
    is_working: bool,
    is_signing_in: bool,
    status: String,
    status_is_error: bool,
    manager_path: Option<String>,
    backend: Option<Arc<dyn GitHubAccounts>>,
    manager: Option<Arc<dyn GitHubAccounts>>,
    work: Task<()>,
}

impl GitHubAccountsDialog {
    /// `backend`: GCM access; by default Git's `credential-manager` command through Core.
    pub fn new(host: SettingsHost, backend: Option<Arc<dyn GitHubAccounts>>, cx: &mut Context<Self>) -> Self {
        let mut state = DialogState::new("GitHub accounts");
        state.width = 480.0;
        state.primary_text = "Close".into();
        state.cancel_text = None;
        state.subtitle = Some("github.com".into());
        let mut dialog = Self {
            state,
            host,
            lifetime: Cancel::new(),
            sign_in_cancel: None,
            accounts: Vec::new(),
            selected: None,
            is_available: false,
            is_working: false,
            is_signing_in: false,
            status: "Checking for Git Credential Manager…".into(),
            status_is_error: false,
            manager_path: None,
            backend,
            manager: None,
            work: Task::ready(()),
        };
        dialog.load(cx);
        dialog
    }

    pub fn accounts(&self) -> &[String] {
        &self.accounts
    }

    pub fn selected_account(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn select_account(&mut self, account: Option<&str>, cx: &mut Context<Self>) {
        self.selected = account.map(String::from);
        cx.notify();
    }

    /// Where Git Credential Manager keeps credentials on this OS (the explanation under the title).
    pub fn store_text(&self) -> &'static str {
        match self.host.os() {
            OsFamily::Windows => {
                "Git Credential Manager remembers HTTPS sign-ins in your configured credential store. The standard store on Windows is Windows Credential Manager."
            }
            OsFamily::MacOs => {
                "Git Credential Manager remembers HTTPS sign-ins in your configured credential store. The standard store on macOS is the login keychain."
            }
            OsFamily::Linux => {
                "Git Credential Manager remembers HTTPS sign-ins in the credential store configured in credential.credentialStore (for example the Secret Service)."
            }
        }
    }

    pub fn is_available(&self) -> bool {
        self.is_available
    }

    pub fn is_working(&self) -> bool {
        self.is_working
    }

    pub fn is_signing_in(&self) -> bool {
        self.is_signing_in
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn status_is_error(&self) -> bool {
        self.status_is_error
    }

    pub fn manager_path(&self) -> Option<&str> {
        self.manager_path.as_deref()
    }

    pub fn can_sign_in(&self) -> bool {
        self.is_available && !self.is_working
    }

    pub fn can_forget(&self) -> bool {
        self.is_available && !self.is_working && self.selected.is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.is_available && self.accounts.is_empty()
    }

    /// Signs in through the browser as a tracked operation ("Waiting for sign-in…") that Cancel stops.
    pub fn sign_in(&mut self, cx: &mut Context<Self>) {
        let operations = self.host.operations.clone();
        self.run(cx, async move |this, cx, lifetime| {
            let git = this
                .read_with(cx, |dialog, _| dialog.manager.clone())?
                .ok_or_else(|| anyhow::anyhow!("Git Credential Manager is not available."))?;
            let linked = lifetime.child();
            let cancel = linked.token().clone();
            let handle = operations.update(cx, |tracker, cx| {
                tracker.start_linked("Waiting for sign-in…", OperationOptions::READ, Some(&cancel), cx)
            })?;
            this.update(cx, |dialog, cx| {
                dialog.sign_in_cancel = Some(cancel.clone());
                dialog.is_signing_in = true;
                dialog.status = "Waiting for the browser sign-in…".into();
                cx.notify();
            })?;
            let (backend, token) = (git.clone(), handle.cancel().clone());
            let result = cx.background_executor().spawn(async move { backend.sign_in(&token) }).await;
            let id = handle.id();
            operations.update(cx, |tracker, cx| tracker.finish(id, &result, Some("Signed in to GitHub".into()), cx));
            this.update(cx, |dialog, cx| {
                dialog.sign_in_cancel = None;
                dialog.is_signing_in = false;
                cx.notify();
            })?;
            drop(linked);
            result?;
            refresh(&this, cx, git, lifetime).await
        });
    }

    /// Stops a sign-in that is waiting for the browser (GCM's process is stopped).
    pub fn cancel_sign_in(&mut self) {
        if let Some(cancel) = &self.sign_in_cancel {
            cancel.cancel();
        }
    }

    /// Asks for a confirmation naming the account (Enter keeps it), then forgets it.
    pub fn forget(this: &Entity<Self>, cx: &mut App) -> Task<()> {
        let (host, account) = this.read_with(cx, |dialog, _| (dialog.host.clone(), dialog.selected.clone()));
        let Some(account) = account else { return Task::ready(()) };
        let confirmed = host.dialogs.update(cx, |dialogs, cx| {
            dialogs.confirm_over(
                "Forget GitHub account?",
                "Git Credential Manager removes the saved github.com sign-in for this account. The credential store is shared: every Git tool on this computer that uses Git Credential Manager will ask this account to sign in again.",
                Some(format!("{account} · github.com").into()),
                "Forget account",
                true,
                cx,
            )
        });
        let this = this.clone();
        cx.spawn(async move |cx| {
            if !confirmed.await {
                return;
            }
            this.update(cx, |dialog, cx| dialog.run_forget(account, cx));
        })
    }

    fn run_forget(&mut self, account: String, cx: &mut Context<Self>) {
        let operations = self.host.operations.clone();
        self.run(cx, async move |this, cx, lifetime| {
            let git = this
                .read_with(cx, |dialog, _| dialog.manager.clone())?
                .ok_or_else(|| anyhow::anyhow!("Git Credential Manager is not available."))?;
            let (backend, name) = (git.clone(), account.clone());
            cx.background_executor().spawn(async move { backend.forget(&name) }).await?;
            operations.update(cx, |tracker, cx| {
                tracker.show_notice(Some(format!("Forgot {account} on github.com").into()), Vec::new(), cx)
            });
            refresh(&this, cx, git, lifetime).await
        });
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let host = self.host.clone();
        let backend = self.backend.clone();
        self.run(cx, async move |this, cx, lifetime| {
            let (discovery, git_path) = this.read_with(cx, |dialog, cx| {
                (dialog.host.discovery.clone(), dialog.host.git_path(cx))
            })?;
            let manager = cx
                .background_executor()
                .spawn(async move { discovery.credential_manager(git_path.as_deref()) })
                .await;
            let git: Arc<dyn GitHubAccounts> = match backend {
                Some(backend) => backend,
                None => {
                    let found = cx.update(|cx| host.git(cx)).await;
                    match found {
                        Some(git) => Arc::new(GitCredentialManagerAccounts(git)),
                        None => anyhow::bail!("Choose Git in Settings."),
                    }
                }
            };
            let (probe, token) = (git.clone(), lifetime.clone());
            let version = match cx.background_executor().spawn(async move { probe.version(&token) }).await {
                Ok(version) => version,
                Err(error) if error.downcast_ref::<GitError>().is_some() && !is_cancelled(&error) => {
                    // Git could not run it: either it is not installed, or it is installed where Git does not look.
                    anyhow::bail!(match (manager.available(), &manager.path) {
                        (true, Some(path)) => format!(
                            "Git Credential Manager is installed at {path}, but Git cannot run it. Add its folder to PATH and try again."
                        ),
                        _ => manager.description.clone(),
                    });
                }
                Err(error) => return Err(error),
            };
            this.update(cx, |dialog, cx| {
                dialog.manager_path = Some(match &manager.path {
                    Some(path) => {
                        format!("Git Credential Manager {} · {path}", version.split(' ').next().unwrap_or(&version))
                    }
                    None => format!("Git Credential Manager {version}"),
                });
                dialog.manager = Some(git.clone());
                dialog.is_available = true;
                cx.notify();
            })?;
            let git = this
                .read_with(cx, |dialog, _| dialog.manager.clone())?
                .ok_or_else(|| anyhow::anyhow!("Git Credential Manager is not available."))?;
            refresh(&this, cx, git, lifetime).await
        });
    }

    /// Runs one piece of work at a time (C#: `RunAsync`): the dialog is working meanwhile; a cancellation says
    /// "Cancelled", another error is the status, in red.
    fn run<F>(&mut self, cx: &mut Context<Self>, action: F)
    where
        F: AsyncFnOnce(WeakEntity<Self>, &mut AsyncApp, Cancel) -> anyhow::Result<()> + 'static,
    {
        if self.is_working || self.lifetime.is_cancelled() {
            return;
        }
        self.is_working = true;
        self.status_is_error = false;
        cx.notify();
        let lifetime = self.lifetime.clone();
        self.work = cx.spawn(async move |this, cx| {
            let result = action(this.clone(), cx, lifetime).await;
            let _ = this.update(cx, |dialog, cx| {
                if let Err(error) = result
                    && !dialog.state.is_closed()
                {
                    if is_cancelled(&error) {
                        dialog.status = "Cancelled".into();
                    } else {
                        dialog.status = error.to_string();
                        dialog.status_is_error = true;
                    }
                }
                dialog.is_working = false;
                cx.notify();
            });
        });
    }

    fn apply_accounts(&mut self, accounts: Vec<String>, cx: &mut Context<Self>) {
        let selected = self.selected.take();
        self.selected = selected.filter(|selected| accounts.contains(selected)).or_else(|| accounts.first().cloned());
        self.status = match accounts.len() {
            0 => "No GitHub accounts saved".to_string(),
            1 => "1 saved GitHub account".to_string(),
            count => format!("{count} saved GitHub accounts"),
        };
        self.status_is_error = false;
        self.accounts = accounts;
        cx.notify();
    }
}

async fn refresh(
    this: &WeakEntity<GitHubAccountsDialog>,
    cx: &mut AsyncApp,
    git: Arc<dyn GitHubAccounts>,
    cancel: Cancel,
) -> anyhow::Result<()> {
    let accounts = cx.background_executor().spawn(async move { git.list(&cancel) }).await?;
    this.update(cx, |dialog, cx| dialog.apply_accounts(accounts, cx))?;
    Ok(())
}

impl EventEmitter<DialogEvent> for GitHubAccountsDialog {}

impl DialogModel for GitHubAccountsDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn on_closed(&mut self, _accepted: bool, cx: &mut Context<Self>) {
        cancel_off_ui(self.lifetime.clone(), cx);
    }
}
