//! GitHub accounts: the sign-ins saved for github.com. The built-in engine reads and writes the system's credential
//! store itself (Windows Credential Manager, the macOS Keychain, the desktop's password store), in the format Git
//! Credential Manager uses, so both see the same accounts. The dialog lists the accounts, signs in with the sign-in
//! dialog (a user name and a personal access token, no browser), and forgets an account after a confirmation that
//! names it. Closing the dialog cancels whatever it started.
//!
//! Deviations from R32 and the C# app: no Git Credential Manager probe and no browser sign-in. A sign-in is saved only
//! where the engine can write the store (`GitHubAccounts::can_save`); where it cannot, the button says why.
//! `forget` takes the dialog's entity (it shows a confirmation over the dialog).

use std::sync::Arc;

use gpui::{App, AppContext as _, AsyncApp, Context, Entity, EventEmitter, Task, WeakEntity};
use sgd_core::{Cancel, is_cancelled};

use super::SettingsHost;
use crate::dialogs::{DialogEvent, DialogModel, DialogState, cancel_off_ui};
use crate::platform::OsFamily;
use crate::secret::Secret;
use crate::signin::{CredentialsDialog, CredentialsPrompt, CredentialsReason};

/// What the accounts dialog needs from the sign-in store (a fake in tests and screenshots). Blocking: the dialog calls
/// it on a worker. The built-in engine's implementation is `signin::adapter::CoreGitHubAccounts`.
pub trait GitHubAccounts: Send + Sync {
    fn list(&self, cancel: &Cancel) -> anyhow::Result<Vec<String>>;
    fn forget(&self, account: &str) -> anyhow::Result<()>;
    /// Whether a sign-in can be written to the store.
    fn can_save(&self) -> bool;
    /// Saves a sign-in for github.com.
    fn sign_in(&self, username: &str, token: &Secret) -> anyhow::Result<()>;
}

pub struct GitHubAccountsDialog {
    state: DialogState,
    host: SettingsHost,
    lifetime: Cancel,
    accounts: Vec<String>,
    selected: Option<String>,
    is_available: bool,
    /// The list was read at least once (before that it is not "empty", it is unknown).
    is_loaded: bool,
    is_working: bool,
    can_save: bool,
    status: String,
    status_is_error: bool,
    backend: Option<Arc<dyn GitHubAccounts>>,
    store: Option<Arc<dyn GitHubAccounts>>,
    work: Task<()>,
}

impl GitHubAccountsDialog {
    /// `backend`: the sign-in store; by default the built-in engine's.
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
            accounts: Vec::new(),
            selected: None,
            is_available: false,
            is_loaded: false,
            is_working: false,
            can_save: false,
            status: "Reading the saved sign-ins…".into(),
            status_is_error: false,
            backend,
            store: None,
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

    /// Where the sign-ins are kept on this OS (the explanation under the title).
    pub fn store_text(&self) -> &'static str {
        match self.host.os() {
            OsFamily::Windows => {
                "Sign-ins are kept in Windows Credential Manager, in the format Git Credential Manager uses, so both see the same accounts."
            }
            OsFamily::MacOs => {
                "Sign-ins are kept in the macOS login keychain, in the format Git Credential Manager uses, so both see the same accounts."
            }
            OsFamily::Linux => {
                "Sign-ins are kept in the desktop's password store (the Secret Service), in the format Git Credential Manager uses, so both see the same accounts."
            }
        }
    }

    pub fn is_available(&self) -> bool {
        self.is_available
    }

    pub fn is_working(&self) -> bool {
        self.is_working
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn status_is_error(&self) -> bool {
        self.status_is_error
    }

    /// Signing in needs a store the engine can write.
    pub fn can_sign_in(&self) -> bool {
        self.is_available && !self.is_working && self.can_save
    }

    /// Why Sign in is off, for its tooltip.
    pub fn sign_in_tooltip(&self) -> &'static str {
        if self.can_save {
            "Sign in to github.com with a user name and a personal access token"
        } else {
            "Saving a sign-in is not possible here. Your sign-in is kept until the app closes."
        }
    }

    pub fn can_forget(&self) -> bool {
        self.is_available && !self.is_working && self.selected.is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.is_loaded && self.accounts.is_empty()
    }

    /// Asks for a user name and a personal access token in the sign-in dialog (over this one), then saves them.
    pub fn sign_in(this: &Entity<Self>, cx: &mut App) -> Task<()> {
        let (host, can_save) = this.read_with(cx, |dialog, _| (dialog.host.clone(), dialog.can_save));
        let prompt = CredentialsPrompt {
            url: "https://github.com/".into(),
            host: "github.com".into(),
            username: None,
            reason: CredentialsReason::NothingStored,
            saved_refused: false,
            username_locked: false,
            large_files: None,
            header_kept_back: None,
        };
        let os = host.os();
        let dialog = cx.new(|_| CredentialsDialog::new(prompt, can_save, os));
        let accepted = host.dialogs.update(cx, |dialogs, cx| dialogs.show_over(dialog.clone(), cx));
        let this = this.clone();
        cx.spawn(async move |cx| {
            if !accepted.await {
                return;
            }
            let (username, secret, _) = dialog.update(cx, |dialog, _| dialog.take_answer());
            this.update(cx, |dialog, cx| dialog.run_sign_in(username, secret, cx));
        })
    }

    fn run_sign_in(&mut self, username: String, secret: Secret, cx: &mut Context<Self>) {
        let operations = self.host.operations.clone();
        self.run(cx, async move |this, cx, lifetime| {
            let store = this
                .read_with(cx, |dialog, _| dialog.store.clone())?
                .ok_or_else(|| anyhow::anyhow!("The sign-in store is not available."))?;
            let backend = store.clone();
            cx.background_executor()
                .spawn(crate::threading::guarded(async move { backend.sign_in(&username, &secret) }))
                .await?;
            operations
                .update(cx, |tracker, cx| tracker.show_notice(Some("Signed in to GitHub".into()), Vec::new(), cx));
            refresh(&this, cx, store, lifetime).await
        });
    }

    /// Asks for a confirmation naming the account (Enter keeps it), then forgets it.
    pub fn forget(this: &Entity<Self>, cx: &mut App) -> Task<()> {
        let (host, account) = this.read_with(cx, |dialog, _| (dialog.host.clone(), dialog.selected.clone()));
        let Some(account) = account else { return Task::ready(()) };
        let confirmed = host.dialogs.update(cx, |dialogs, cx| {
            dialogs.confirm_over(
                "Forget GitHub account?",
                "The saved github.com sign-in for this account is removed from the system's credential store. Git Credential Manager and every other Git tool that reads that store will ask this account to sign in again.",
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
            let store = this
                .read_with(cx, |dialog, _| dialog.store.clone())?
                .ok_or_else(|| anyhow::anyhow!("The sign-in store is not available."))?;
            let (backend, name) = (store.clone(), account.clone());
            cx.background_executor().spawn(crate::threading::guarded(async move { backend.forget(&name) })).await?;
            operations.update(cx, |tracker, cx| {
                tracker.show_notice(Some(format!("Forgot {account} on github.com").into()), Vec::new(), cx)
            });
            refresh(&this, cx, store, lifetime).await
        });
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let host = self.host.clone();
        let backend = self.backend.clone();
        self.run(cx, async move |this, cx, lifetime| {
            let store: Arc<dyn GitHubAccounts> = match backend {
                Some(backend) => backend,
                None => match cx.update(|cx| host.git(cx)).await {
                    Some(git) => crate::signin::adapter::github_accounts(&git),
                    None => anyhow::bail!("The Git engine is not available."),
                },
            };
            this.update(cx, |dialog, cx| {
                dialog.can_save = store.can_save();
                dialog.store = Some(store.clone());
                dialog.is_available = true;
                cx.notify();
            })?;
            refresh(&this, cx, store, lifetime).await
        });
    }

    /// Runs one piece of work at a time: the dialog is working meanwhile; a cancellation says "Cancelled", another
    /// error is the status, in red.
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
        self.is_loaded = true;
        cx.notify();
    }
}

async fn refresh(
    this: &WeakEntity<GitHubAccountsDialog>,
    cx: &mut AsyncApp,
    store: Arc<dyn GitHubAccounts>,
    cancel: Cancel,
) -> anyhow::Result<()> {
    let accounts =
        cx.background_executor().spawn(crate::threading::guarded_read(async move { store.list(&cancel) })).await?;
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
