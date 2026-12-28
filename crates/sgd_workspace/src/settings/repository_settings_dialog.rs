//! Port of `Settings/RepositorySettingsDialog.cs`: Repository settings (PARITY §10, R32's `RemoteSettingsWindow`),
//! one dialog at a time with Esc closing it (inconsistency 17): alias, the repository's commit identity (Automatic,
//! App default that keeps following the default, inconsistency 16, or a profile), and the remotes: add one, edit its
//! URL, its authentication mode and HTTPS account, check the saved connection (a tracked, cancellable operation that
//! shows "Waiting for sign-in…"), open its website, and manage GitHub accounts. Git work runs on workers; the dialog
//! stays usable meanwhile and a remote read for a remote the user has left is dropped. "Speed up Git" shows the
//! repository's speed-ups as read behind the open dialog; a change applies after Save as a tracked operation (the
//! shell's `SettingsShell::apply_speed_up`).
//!
//! Takes from the shell (`SettingsHost`): the open checkout (`SettingsShell::session`), `repository_saved`,
//! `apply_speed_up`, and the host's Git, tools and settings. Not part of this port: the "open once" rule
//! (inconsistency 17) and the commands that open the dialog, which are `SettingsFeature`'s.
//!
//! Deviations: C# `LatestRequest` tickets are generation numbers; the dialog's status follows the tracked operation
//! by observing the operation tracker; `show_github_accounts_dialog` and `edit_identities` take the dialog's entity
//! (they show a dialog over this one).

use std::path::Path;

use gpui::{App, AppContext as _, AsyncApp, Context, Entity, EventEmitter, Subscription, Task, WeakEntity};
use sgd_core::{
    Cancel, Git, GitError, GitSpeedUpState, Linked, NativeRefreshState, Remote, RepositoryLocation, RepositorySignIn,
    WriteKind, is_cancelled, repository_key,
};

use super::remote_authentication::{AuthenticationRules, RemoteAuthenticationStore, RemoteUrls, RepositoryPreferences};
use super::settings_dialog::IdentityChoice;
use super::{
    AuthenticationFields, AuthenticationFieldsChanged, CommitIdentities, GitAuthentication, GitAuthenticationKind,
    GitHubAccountsDialog, GitIdentity, IdentitiesDialog, IdentityEditor, PathKeys, RecentRepository,
    RepositoryIdentityChoice, SettingsHost, SignInWatch,
};
use crate::dialogs::{Accepting, DialogEvent, DialogModel, DialogState, cancel_off_ui};
use crate::operations::{OperationError, OperationHandle, OperationOptions, PROGRESS_DELAY};
use crate::platform::OsFamily;
use crate::signin::dialogs::password_store_name;

/// The Repository settings checkbox. What it turns on is said once, by `speed_up_hint` under it.
/// C#: `SpeedUpFeature.SettingLabel`.
pub const SPEED_UP_LABEL: &str = "Speed up Git";

/// The built-in engine's checkbox in place of Speed up Git (design note `speedup-native`, 4).
pub const REFRESH_LABEL: &str = "Refresh from file changes";

/// The hint under "Refresh from file changes".
pub const REFRESH_HINT: &str =
    "Simple Git Desktop watches this repository's files and reads only what changed. Not available on network drives.";

/// The Turn off button's operation, in the dialog and the status row.
pub const TURNING_OFF_GIT_SPEED_UPS: &str = "Turning off Git's own speed-ups…";

/// The hint under the checkbox: Linux has no file monitor daemon. C#: `SpeedUpFeature.Hint`.
pub fn speed_up_hint(os: OsFamily) -> &'static str {
    if os == OsFamily::Linux {
        "Turns on Git's untracked-files cache. Other Git tools use it too."
    } else {
        "Turns on Git's file monitor and untracked-files cache. Other Git tools use them too."
    }
}

/// A remote in the list, or the "new remote" row. C#: `RemoteChoice`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteChoice {
    pub name: String,
    pub is_new: bool,
}

impl RemoteChoice {
    /// "New remote…" for the new row, else the name.
    pub fn caption(&self) -> &str {
        if self.is_new { "New remote…" } else { &self.name }
    }
}

/// The speed-ups as read behind the dialog, with the Git and checkout a change applies to.
#[derive(Clone)]
struct SpeedUpReading {
    git: Git,
    location: RepositoryLocation,
    state: GitSpeedUpState,
}

/// What a piece of remote work gets: its token and, when tracked, its operation.
pub struct WorkContext {
    pub cancel: Cancel,
    pub handle: Option<OperationHandle>,
    /// Which work this is: other work that replaced it speaks for the dialog since.
    id: u64,
}

/// The work running now (C#: `_work`, `_workOperation`).
struct Work {
    id: u64,
    cancel: Cancel,
    _link: Linked,
    _follow: Option<Subscription>,
}

/// C#: `RepositorySettingsDialog`.
pub struct RepositorySettingsDialog {
    state: DialogState,
    host: SettingsHost,
    entry: RecentRepository,
    path: Option<String>,
    authentication: Entity<AuthenticationFields>,
    _authentication_subscriptions: [Subscription; 2],
    lifetime: Cancel,
    git: Option<Git>,
    repository: Option<RepositoryLocation>,
    identity_edits: Option<IdentityEditor>,
    alias: String,
    identity: IdentityChoice,
    identity_choices: Vec<IdentityChoice>,
    remotes: Vec<RemoteChoice>,
    /// The remotes that can't be chosen: their names are not UTF-8 text.
    unusable_remotes: Vec<String>,
    selected_remote: Option<usize>,
    new_remote_name: String,
    url: String,
    account: String,
    account_choices: Vec<String>,
    accounts_loaded: bool,
    is_loading_accounts: bool,
    saved_remote: Option<Remote>,
    saved_authentication: Option<GitAuthentication>,
    /// What the repository says about the sign-in of the selected remote, as read with it.
    sign_in: RepositorySignIn,
    /// The box "Use a sign-in of its own for this repository", as shown.
    own_sign_in: bool,
    is_ready: bool,
    status: Option<String>,
    status_is_error: bool,
    is_working: bool,
    can_cancel_work: bool,
    work: Option<Work>,
    work_ids: u64,
    work_task: Task<()>,
    remote_read: u64,
    remote_cancel: Cancel,
    account_read: u64,
    account_cancel: Cancel,
    account_task: Task<()>,
    speed_up_read: Option<SpeedUpReading>,
    speed_up_problem: Option<String>,
    speed_up: bool,
    /// Speed up Git is not offered under the built-in engine: no checkbox, no read, nothing changed.
    speed_up_offered: bool,
    /// Under the built-in engine: "Refresh from file changes" as the box shows it (saved per repository).
    refresh_from_changes: bool,
    /// Under the built-in engine: the checkout's drive and Git's own speed-ups, read with the remotes.
    native_refresh: Option<NativeRefreshState>,
}

impl RepositorySettingsDialog {
    /// `path`: the checkout to read the remotes in; `None` for a repository that is not open, whose checkout (or
    /// main checkout when that is gone) is found behind the open dialog.
    pub fn new(host: SettingsHost, entry: RecentRepository, path: Option<String>, cx: &mut Context<Self>) -> Self {
        let mut state = DialogState::new(format!("Repository settings · {}", entry.caption()));
        state.width = 580.0;
        state.primary_text = "Save".into();
        state.subtitle = Some(path.clone().unwrap_or_else(|| entry.checkout_path.clone()).into());
        let authentication = host.create_authentication_fields(cx);
        let changed = cx.subscribe(&authentication, |dialog, _, _: &AuthenticationFieldsChanged, cx| {
            if !dialog.show_github_accounts(cx) {
                dialog.reset_accounts();
            }
            cx.notify();
        });
        let observed = cx.observe(&authentication, |_, _, cx| cx.notify());
        let selected = CommitIdentities::choice_for(host.settings.read(cx).current(), &entry.common_directory);
        let mut dialog = Self {
            state,
            alias: entry.alias.clone().unwrap_or_default(),
            host,
            entry,
            path,
            authentication,
            _authentication_subscriptions: [changed, observed],
            lifetime: Cancel::new(),
            git: None,
            repository: None,
            identity_edits: None,
            identity: IdentityChoice::new(
                CommitIdentities::AUTOMATIC_CAPTION,
                RepositoryIdentityChoice::Automatic,
                None,
            ),
            identity_choices: Vec::new(),
            remotes: Vec::new(),
            unusable_remotes: Vec::new(),
            selected_remote: None,
            new_remote_name: "origin".into(),
            url: String::new(),
            account: String::new(),
            account_choices: Vec::new(),
            accounts_loaded: false,
            is_loading_accounts: false,
            saved_remote: None,
            saved_authentication: None,
            sign_in: RepositorySignIn::default(),
            own_sign_in: false,
            is_ready: false,
            status: None,
            status_is_error: false,
            is_working: false,
            can_cancel_work: false,
            work: None,
            work_ids: 0,
            work_task: Task::ready(()),
            remote_read: 0,
            remote_cancel: Cancel::new(),
            account_read: 0,
            account_cancel: Cancel::new(),
            account_task: Task::ready(()),
            speed_up_read: None,
            speed_up_problem: None,
            speed_up: false,
            speed_up_offered: true,
            refresh_from_changes: true,
            native_refresh: None,
        };
        dialog.identity = dialog.rebuild_identity_choices(&selected, cx);
        dialog.load(cx);
        dialog.speed_up_offered = !dialog.host.engine_is_builtin(cx);
        if dialog.speed_up_offered {
            dialog.load_speed_up(cx);
        } else {
            dialog.refresh_from_changes = RepositoryPreferences::refreshes_from_file_changes(
                dialog.host.settings.read(cx).current(),
                &dialog.entry.common_directory,
            );
        }
        dialog
    }

    // ------------------------------------------------------------------ what the view shows

    pub fn entry(&self) -> &RecentRepository {
        &self.entry
    }

    pub fn common_directory(&self) -> &str {
        &self.entry.common_directory
    }

    pub fn authentication(&self) -> &Entity<AuthenticationFields> {
        &self.authentication
    }

    pub fn identity_choices(&self) -> &[IdentityChoice] {
        &self.identity_choices
    }

    pub fn remotes(&self) -> &[RemoteChoice] {
        &self.remotes
    }

    pub fn account_choices(&self) -> &[String] {
        &self.account_choices
    }

    pub fn alias_placeholder(&self) -> String {
        let trimmed = self.entry.main_path.trim_end_matches(['/', '\\']);
        let name = trimmed.rsplit(['/', '\\']).next().unwrap_or("");
        if name.is_empty() { self.entry.main_path.clone() } else { name.to_string() }
    }

    pub fn alias(&self) -> &str {
        &self.alias
    }

    pub fn set_alias(&mut self, alias: &str, cx: &mut Context<Self>) {
        if self.alias != alias {
            self.alias = alias.to_string();
            cx.notify();
        }
    }

    pub fn identity(&self) -> &IdentityChoice {
        &self.identity
    }

    pub fn set_identity(&mut self, choice: IdentityChoice, cx: &mut Context<Self>) {
        self.identity = choice;
        cx.notify();
    }

    pub fn selected_remote(&self) -> Option<&RemoteChoice> {
        self.selected_remote.and_then(|index| self.remotes.get(index))
    }

    /// Chooses a remote in the list (an index into `remotes`): reads it, or starts a new one.
    pub fn select_remote(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.remotes.len() || self.selected_remote == Some(index) {
            return;
        }
        self.selected_remote = Some(index);
        let choice = self.remotes[index].clone();
        if choice.is_new {
            self.start_new_remote(cx);
        } else if self.repository.is_some() {
            self.read_remote(choice.name, cx);
        }
        cx.notify();
    }

    pub fn is_new_remote(&self) -> bool {
        self.selected_remote().is_some_and(|remote| remote.is_new)
    }

    pub fn new_remote_name(&self) -> &str {
        &self.new_remote_name
    }

    pub fn set_new_remote_name(&mut self, name: &str, cx: &mut Context<Self>) {
        let name = name.trim();
        if self.new_remote_name != name {
            self.new_remote_name = name.to_string();
            cx.notify();
        }
    }

    pub fn remote_name_error(&self) -> Option<String> {
        if self.is_new_remote() && !self.url.trim().is_empty() {
            self.check_remote_name(&self.new_remote_name)
        } else {
            None
        }
    }

    /// The field's text. A saved address with a password is shown without it.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The address the field stands for: the saved one, password included, for as long as the field is as it was filled.
    fn real_url(&self) -> &str {
        match &self.saved_remote {
            Some(saved) if self.url == sgd_core::shown_address(&saved.url) => &saved.url,
            _ => self.url.trim(),
        }
    }

    /// The field shows less than the saved address: it has a sign-in that stays where it is.
    pub fn url_hides_a_sign_in(&self) -> bool {
        self.real_url() != self.url.trim()
    }

    pub fn set_url(&mut self, url: &str, cx: &mut Context<Self>) {
        if self.url == url {
            return;
        }
        self.url = url.to_string();
        let url = self.real_url().to_string();
        self.authentication.update(cx, |fields, cx| fields.set_url(url, cx));
        self.reset_accounts();
        cx.notify();
    }

    /// The HTTPS account (user name in the URL, the account hint for Git Credential Manager).
    pub fn account(&self) -> &str {
        &self.account
    }

    pub fn set_account(&mut self, account: &str, cx: &mut Context<Self>) {
        let account = account.trim();
        if self.account != account {
            self.account = account.to_string();
            cx.notify();
        }
    }

    pub fn is_loading_accounts(&self) -> bool {
        self.is_loading_accounts
    }

    /// The repository was opened and the selected remote read: the remote fields can be edited.
    pub fn is_ready(&self) -> bool {
        self.is_ready
    }

    pub fn has_remote(&self) -> bool {
        self.selected_remote().is_some_and(|remote| !remote.is_new)
    }

    pub fn show_account(&self, cx: &App) -> bool {
        self.authentication.read(cx).uses_https_account()
    }

    pub fn show_github_accounts(&self, cx: &App) -> bool {
        self.authentication.read(cx).uses_https_account() && RemoteUrls::is_github_https(self.real_url())
    }

    /// What the sign-in of this repository alone would be saved under, without the scheme: by the saved address as the
    /// configuration rewrites it, or by the address as typed.
    fn own_sign_in_key(&self) -> Option<String> {
        let typed = match &self.saved_remote {
            Some(saved) if saved.url == self.real_url() => self.sign_in.key.clone(),
            _ => repository_key(self.real_url()),
        };
        typed.map(|key| key.split_once("://").map_or(key.clone(), |(_, rest)| rest.to_string()))
    }

    /// The box for a sign-in of this repository's own is offered beside the HTTPS account, and wherever it is on.
    pub fn offers_own_sign_in(&self, cx: &App) -> bool {
        self.git.as_ref().is_some_and(Git::is_native)
            && (self.show_account(cx) || self.sign_in.apart)
            && self.own_sign_in_key().is_some()
    }

    pub fn own_sign_in(&self) -> bool {
        self.own_sign_in
    }

    pub fn set_own_sign_in(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.can_edit_remote() {
            self.own_sign_in = on;
            self.state.error = None;
            self.tell_where_it_asks(cx);
            cx.notify();
        }
    }

    pub fn own_sign_in_hint(&self, cx: &App) -> String {
        let key = self.own_sign_in_key().unwrap_or_default();
        let server = key.split('/').next().unwrap_or_default();
        if self.own_sign_in {
            let store = password_store_name(self.host.os());
            let counts = if self.helpers_off() {
                " It is used here even when your Git settings switch saved sign-ins off (an empty credential.helper)."
            } else {
                ""
            };
            format!(
                "Kept in {store} for {key}. Its submodules and large files on {server} use it. Other repositories don't.{counts}"
            )
        } else if !self.helpers_off() {
            format!("It uses the sign-in saved for {server}, like your other repositories.")
        } else if self.counts_by_its_account(cx) {
            "It uses the sign-in saved for the account above.".to_string()
        } else {
            "Your Git settings switch saved sign-ins off for this address (an empty credential.helper), so the app asks for the sign-in and keeps it until it closes.".to_string()
        }
    }

    /// What is said under the HTTPS account: which saved sign-in the app uses for it, if any.
    pub fn account_hint(&self, cx: &App) -> &'static str {
        if !self.helpers_off() {
            "Stored as the user name in the remote URL. The app uses the sign-in saved for this account. No password is stored."
        } else if self.counts_by_its_account(cx) && !self.own_sign_in {
            "Stored as the user name in the remote URL. No password is stored. The sign-in saved for this account is used here even when your Git settings switch saved sign-ins off (an empty credential.helper)."
        } else {
            "Stored as the user name in the remote URL. No password is stored."
        }
    }

    /// The Git settings switch saved sign-ins off for the address that is saved and shown.
    fn helpers_off(&self) -> bool {
        self.sign_in.helpers_off && self.saved_remote.as_ref().is_some_and(|saved| saved.url == self.real_url())
    }

    /// For the sentence about "Automatic", which else speaks of the sign-in saved for the server.
    fn tell_where_it_asks(&self, cx: &mut Context<Self>) {
        let saved = self.saved_remote.as_ref().filter(|_| self.sign_in.helpers_off && !self.own_sign_in);
        let url = saved.map(|saved| saved.url.clone());
        self.authentication.update(cx, |fields, cx| fields.set_asks_for(url, cx));
    }

    /// The remote is set to sign in as the account it names, which counts more than those settings. (A name in the address
    /// alone doesn't.)
    fn counts_by_its_account(&self, cx: &App) -> bool {
        self.authentication.read(cx).mode().kind == GitAuthenticationKind::HttpsGcm
            && self.show_account(cx)
            && !self.account.trim().is_empty()
    }

    /// "Forget sign-in" is offered while the box is on and the repository is saved that way.
    pub fn shows_forget_sign_in(&self) -> bool {
        self.own_sign_in && self.sign_in.apart && self.has_remote()
    }

    /// Removes the sign-in saved for this repository, at once.
    pub fn forget_sign_in(&mut self, cx: &mut Context<Self>) {
        let (Some(remote), Some(repository), Some(git)) =
            (self.selected_remote().cloned(), self.repository.clone(), self.git.clone())
        else {
            return;
        };
        if !self.shows_forget_sign_in() || !self.can_edit_remote() {
            return;
        }
        self.run_work("Forgetting the sign-in…".to_string(), false, false, cx, async move |this, cx, _| {
            let name = remote.name.clone();
            cx.background_executor()
                .spawn(crate::threading::guarded(async move { git.forget_repository_sign_in(&repository, &name) }))
                .await?;
            this.update(cx, |dialog, cx| {
                dialog.set_status(Some("Forgotten. The app asks again when the server wants a sign-in."), false, cx);
            })?;
            Ok(None)
        });
    }

    pub fn can_edit_remote(&self) -> bool {
        self.is_ready && !self.is_working && self.write_blocked(WriteKind::SaveRemote).is_none()
    }

    /// Why this repository offers no such write (the built-in engine only reads it), or `None`.
    fn write_blocked(&self, write: WriteKind) -> Option<String> {
        self.git.as_ref()?.write_blocked(self.repository.as_ref()?, write).map(str::to_string)
    }

    pub fn can_check(&self) -> bool {
        self.is_ready && !self.is_working && self.has_remote()
    }

    pub fn has_unsaved_remote_changes(&self, cx: &App) -> bool {
        self.saved_remote.as_ref().is_some_and(|saved| {
            saved.url != self.real_url()
                || saved.account != self.effective_account(cx)
                || self.authentication.read(cx).value() != normalized(self.saved_authentication.as_ref())
                || self.own_sign_in != self.sign_in.apart
        })
    }

    /// Why the remote cannot be saved as entered (mode and URL do not fit, a path is missing), shown once.
    pub fn remote_error(&self, cx: &App) -> Option<String> {
        if !self.is_ready || self.is_working {
            return None;
        }
        let problem = self.remote_problem(cx)?;
        let fields = self.authentication.read(cx);
        let hidden = [fields.key_error(), self.remote_name_error()];
        if hidden.iter().any(|other| other.as_deref() == Some(problem.as_str())) { None } else { Some(problem) }
    }

    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// Which remotes are not in the list, and why.
    pub fn remotes_note(&self) -> Option<String> {
        let names = self.unusable_remotes.join(", ");
        (!names.is_empty()).then(|| format!("Not usable, the name is not UTF-8 text: {names}"))
    }

    pub fn has_status(&self) -> bool {
        self.status.as_ref().is_some_and(|status| !status.is_empty())
    }

    pub fn status_is_error(&self) -> bool {
        self.status_is_error
    }

    /// A remote read or a connection check is running (progress bar and Cancel in the remote section).
    pub fn is_working(&self) -> bool {
        self.is_working
    }

    pub fn can_cancel_work(&self) -> bool {
        self.can_cancel_work
    }

    // ------------------------------------------------------------------ speed up Git

    /// Whether the dialog shows the Speed up Git checkbox at all: not under the built-in engine, which has no Git
    /// program to turn the speed-ups on in.
    pub fn speed_up_offered(&self) -> bool {
        self.speed_up_offered
    }

    pub fn speed_up_label(&self) -> &'static str {
        SPEED_UP_LABEL
    }

    /// The checkbox: on when the repository's speed-ups are on (read behind the dialog). Saved with the dialog.
    pub fn speed_up(&self) -> bool {
        self.speed_up
    }

    pub fn set_speed_up(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.speed_up != on {
            self.speed_up = on;
            cx.notify();
        }
    }

    /// The speed-ups were read and can be changed.
    pub fn can_change_speed_up(&self) -> bool {
        self.speed_up_read.is_some()
    }

    /// What the checkbox turns on, why part of it cannot run here, or why the speed-ups could not be read.
    pub fn speed_up_hint(&self) -> String {
        if let Some(problem) = &self.speed_up_problem {
            return problem.clone();
        }
        let os = self.host.os();
        let hint = speed_up_hint(os);
        if let Some(read) = &self.speed_up_read {
            if let (false, Some(reason)) = (read.state.file_monitor_supported, &read.state.file_monitor_unavailable)
                && os != OsFamily::Linux
            {
                return format!("{reason} The untracked-files cache still speeds up Git here.");
            }
            if read.state.custom_file_monitor {
                return format!("{hint} The file monitor configured for this repository is kept.");
            }
        }
        hint.to_string()
    }

    // ------------------------------------------------------------------ refresh from file changes (built-in engine)

    /// Whether the dialog shows "Refresh from file changes": under the built-in engine, in place of Speed up Git.
    pub fn refresh_offered(&self) -> bool {
        !self.speed_up_offered
    }

    /// The checkbox: as saved for this repository; unticked on a network drive, where the watcher cannot serve it.
    pub fn refresh_from_changes(&self) -> bool {
        self.refresh_from_changes && !self.on_network_drive()
    }

    /// The box can be changed, except on a network drive.
    pub fn can_change_refresh(&self) -> bool {
        !self.on_network_drive()
    }

    pub fn set_refresh_from_changes(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.refresh_from_changes != on && self.can_change_refresh() {
            self.refresh_from_changes = on;
            cx.notify();
        }
    }

    fn on_network_drive(&self) -> bool {
        self.native_refresh.is_some_and(|state| state.network_drive)
    }

    /// The line about Git's own speed-ups an earlier version or the user's Git left on, with Turn off beside it.
    pub fn git_speed_ups_line(&self) -> Option<&'static str> {
        let state = self.native_refresh?;
        if state.git_file_monitor {
            Some("Git's own file monitor is on for this repository.")
        } else if state.git_untracked_cache {
            Some("Git's own untracked-files cache is on for this repository.")
        } else {
            None
        }
    }

    pub fn can_turn_off_git_speed_ups(&self) -> bool {
        self.git.is_some()
            && self.repository.is_some()
            && !self.is_working
            && self.write_blocked(WriteKind::TurnOffGitSpeedUps).is_none()
    }

    /// Turn off: removes `core.fsmonitor` and `core.untrackedCache` from the repository's configuration file (the
    /// engine's `turn_off_git_speed_ups`), as tracked work with the dialog's progress, then reads the state again.
    pub fn turn_off_git_speed_ups(&mut self, cx: &mut Context<Self>) {
        let (Some(git), Some(location)) = (self.git.clone(), self.repository.clone()) else { return };
        self.run_work(TURNING_OFF_GIT_SPEED_UPS.into(), true, false, cx, async move |this, cx, work| {
            let cancel = work.cancel.clone();
            let state = cx
                .background_executor()
                .spawn(crate::threading::guarded(async move {
                    git.turn_off_git_speed_ups(&location, &cancel)?;
                    git.read_native_refresh(&location)
                }))
                .await?;
            this.update(cx, |dialog, cx| {
                dialog.native_refresh = Some(state);
                cx.notify();
            })?;
            Ok(Some("Git's own speed-ups turned off".to_string()))
        });
    }

    /// The speed-up as read when the dialog opened (`None` until read): Save changes it only when the box differs.
    pub fn speed_up_was_on(&self) -> Option<bool> {
        self.speed_up_read.as_ref().map(|read| read.state.is_on())
    }

    fn load_speed_up(&mut self, cx: &mut Context<Self>) {
        // Captured on the UI thread; the folder checks, the open and the read run behind the dialog.
        let git = self.host.git(cx);
        let session = self.host.shell.session(cx);
        let reuse = session.filter(|session| {
            PathKeys::same(
                Some(&session.location.common_directory.to_string_lossy()),
                Some(&self.entry.common_directory),
            )
        });
        let path = self.path.clone();
        let entry = self.entry.clone();
        let reader = self.host.speed_up_read.clone();
        let git_task = cx.spawn(async move |_, _| git.await);
        drop(self.load_behind(
            "Reading Git speed-ups…",
            move |cancel| async move {
                let git = git_task.await;
                let location = match &reuse {
                    Some(session) => session.location.clone(),
                    None => {
                        let checkout = path.unwrap_or_else(|| {
                            if Path::new(&entry.checkout_path).is_dir() {
                                entry.checkout_path.clone()
                            } else {
                                entry.main_path.clone()
                            }
                        });
                        if !Path::new(&checkout).is_dir() {
                            return Err(anyhow::Error::new(std::io::Error::new(
                                std::io::ErrorKind::NotFound,
                                format!("The folder {checkout} does not exist."),
                            )));
                        }
                        let location = git.open(Path::new(&checkout))?;
                        if !PathKeys::same(
                            Some(&location.common_directory.to_string_lossy()),
                            Some(&entry.common_directory),
                        ) {
                            return Err(anyhow::Error::new(GitError {
                                message: "This path belongs to a different repository.".into(),
                                exit_code: 1,
                            }));
                        }
                        location
                    }
                };
                let state = reader.read(&git, &location, &cancel)?;
                let git = reuse.map_or(git, |session| session.git);
                Ok(SpeedUpReading { git, location, state })
            },
            |dialog, read, _| {
                dialog.speed_up = read.state.is_on();
                dialog.speed_up_problem = None;
                dialog.speed_up_read = Some(read);
            },
            |dialog, error, _| {
                dialog.speed_up_problem = Some(
                    // The app's own reason ("Simple Git Desktop can't use Speed up Git yet: ...") is shown as it
                    // is: it is the answer, not a failure to read.
                    if let Some(unsupported) = sgd_core::unsupported(&error) {
                        unsupported.to_string()
                    } else if error.downcast_ref::<GitError>().is_some()
                        || error.downcast_ref::<std::io::Error>().is_some()
                    {
                        OperationError::headline(&error.to_string())
                    } else {
                        "Git speed-ups could not be read.".to_string()
                    },
                );
            },
            cx,
        ));
    }

    /// After Save: a changed checkbox turns the speed-ups on or off as a tracked operation.
    fn apply_speed_up_after_save(&mut self, cx: &mut Context<Self>) {
        let Some(read) = self.speed_up_read.clone() else { return };
        if self.speed_up == read.state.is_on() {
            return;
        }
        let on = self.speed_up;
        let alias = self.alias.trim();
        let caption = if alias.is_empty() { self.alias_placeholder() } else { alias.to_string() };
        let host = self.host.clone();
        // Posted: it starts once the dialog has closed, after "Repository settings saved".
        cx.spawn(async move |_, cx| {
            cx.update(|cx| host.shell.apply_speed_up(on, read.git, read.location, caption, cx));
        })
        .detach();
    }

    // ------------------------------------------------------------------ actions

    /// Opens the identities manager over this dialog; its changes stay with this dialog until Save.
    pub fn edit_identities(this: &Entity<Self>, cx: &mut App) -> Task<()> {
        let (host, editor) = this.read_with(cx, |dialog, cx| {
            let settings = dialog.host.settings.read(cx).current();
            let detected = CommitIdentities::detected(settings, dialog.profiles(cx), None);
            let editor = match &dialog.identity_edits {
                Some(edits) => edits.cloned(Some(&detected)),
                None => IdentityEditor::new(&settings.author_profiles, &detected),
            };
            (dialog.host.clone(), editor)
        });
        let identities = cx.new(|_| IdentitiesDialog::new(host.clone(), editor, true));
        let shown = host.dialogs.update(cx, |dialogs, cx| dialogs.show_over(identities.clone(), cx));
        identities.update(cx, |dialog, cx| dialog.offer_global_identity(cx));
        let this = this.clone();
        cx.spawn(async move |cx| {
            if !shown.await {
                return;
            }
            let editor = identities.read_with(cx, |dialog, _| dialog.editor.clone());
            this.update(cx, |dialog, cx| {
                let choice = dialog.identity.choice.clone();
                dialog.identity_edits = Some(editor.clone());
                let remapped = match &choice {
                    RepositoryIdentityChoice::Profile(profile) => match editor.updated(Some(profile)) {
                        Some(updated) => RepositoryIdentityChoice::profile(updated),
                        None => RepositoryIdentityChoice::Automatic,
                    },
                    other => other.clone(),
                };
                dialog.identity = dialog.rebuild_identity_choices(&remapped, cx);
                cx.notify();
            });
        })
    }

    /// Runs `git ls-remote` with the saved URL and authentication (R32's "Test saved remote").
    pub fn check_connection(&mut self, cx: &mut Context<Self>) {
        let (Some(remote), Some(repository), Some(git)) = (
            self.selected_remote().cloned().filter(|remote| !remote.is_new),
            self.repository.clone(),
            self.git.clone(),
        ) else {
            return;
        };
        let authentication = self.saved_authentication.clone();
        let unsaved = self.has_unsaved_remote_changes(cx);
        let url = self.saved_remote.as_ref().map(|saved| saved.url.clone());
        let host = self.host.clone();
        self.run_work(format!("Checking {}…", remote.name), true, false, cx, async move |this, cx, work| {
            let (handle, work_id) = (work.handle.expect("a tracked operation"), work.id);
            let may_prompt = AuthenticationRules::may_prompt(authentication.as_ref(), url.as_deref());
            let _watch = SignInWatch::start(&handle, host.clock.as_ref(), may_prompt, None);
            let core_authentication = match authentication.as_ref() {
                Some(authentication) => Some(authentication.to_core()?),
                None => None,
            };
            let flow = host.sign_in_flow(&git);
            let name = remote.name.clone();
            let token = handle.cancel().clone();
            let still_valid = {
                let this = this.clone();
                move |cx: &mut AsyncApp| this.update(cx, |dialog, _| !dialog.state.is_closed()).unwrap_or(false)
            };
            // A question of the network engine (an unknown server, a passphrase, a sign-in) opens its dialog over this
            // one and the check runs again with the answer.
            let checked = flow
                .run(&token.clone(), &still_valid, cx, async |cx| {
                    let (git, repository, name, token, authentication) =
                        (git.clone(), repository.clone(), name.clone(), token.clone(), core_authentication.clone());
                    let asked = token.clone();
                    let answered = cx
                        .background_executor()
                        .spawn(crate::threading::guarded(async move {
                            git.check_remote(&repository, &name, &token, authentication.as_ref())
                        }))
                        .await;
                    match answered {
                        // A question for a person who has closed the dialog is not asked: the check ends as cancelled.
                        Err(error) if !still_valid(cx) && flow.would_ask(&error) => {
                            asked.cancel();
                            Err(anyhow::Error::new(sgd_core::Cancelled))
                        }
                        answered => answered,
                    }
                })
                .await;
            if let Err(error) = checked {
                // a sign-in that was not saved is told beside the failure
                return Err(match flow.take_warnings().into_iter().next() {
                    Some(warning) => anyhow::anyhow!("{error:#} {warning}"),
                    None => error,
                });
            }
            // A sign-in the person asked to save that could not be saved is told here, beside the success.
            let notice = flow.take_warnings().into_iter().next();
            this.update(cx, |dialog, cx| {
                // (other work has taken this check's place: the dialog's status is that work's)
                if dialog.work.as_ref().is_none_or(|running| running.id != work_id) {
                    return;
                }
                let text = if unsaved {
                    "Connection succeeded with the saved settings. Save to use your changes."
                } else {
                    "Connection succeeded"
                };
                let text = match &notice {
                    Some(notice) => format!("{text}. {notice}"),
                    None => text.to_string(),
                };
                dialog.set_status(Some(&text), false, cx);
            })?;
            Ok(Some("Connection succeeded".to_string()))
        });
    }

    pub fn cancel_work(&mut self, cx: &mut Context<Self>) {
        if let Some(work) = &self.work {
            cancel_off_ui(work.cancel.clone(), cx);
        }
    }

    pub fn open_website(&mut self, cx: &mut Context<Self>) {
        let (Some(remote), Some(repository), Some(git)) = (
            self.selected_remote().cloned().filter(|remote| !remote.is_new),
            self.repository.clone(),
            self.git.clone(),
        ) else {
            return;
        };
        let shell = self.host.platform.shell.clone();
        self.run_work(
            format!("Opening the website of {}…", remote.name),
            false,
            false,
            cx,
            async move |this, cx, _| {
                let name = remote.name.clone();
                let page = cx
                    .background_executor()
                    .spawn(crate::threading::guarded_read(async move { git.get_remote_page_for(&repository, &name) }))
                    .await?;
                let Some(page) = page else {
                    this.update(cx, |dialog, cx| dialog.set_status(Some("This remote has no website."), false, cx))?;
                    return Ok(None);
                };
                cx.background_executor()
                    .spawn(crate::threading::caught_into(async move { shell.open_uri(&page) }))
                    .await
                    .map_err(anyhow::Error::new)?;
                Ok(None)
            },
        );
    }

    /// Shows the GitHub accounts dialog over this one; the account list reloads after it closes (R32).
    pub fn show_github_accounts_dialog(this: &Entity<Self>, cx: &mut App) -> Task<()> {
        let (host, shown) = this.read_with(cx, |dialog, cx| (dialog.host.clone(), dialog.show_github_accounts(cx)));
        if !shown {
            return Task::ready(());
        }
        let accounts = cx.new(|cx| GitHubAccountsDialog::new(host.clone(), None, cx));
        let closed = host.dialogs.update(cx, |dialogs, cx| dialogs.show_over(accounts, cx));
        let this = this.clone();
        cx.spawn(async move |cx| {
            closed.await;
            this.update(cx, |dialog, cx| {
                dialog.reset_accounts();
                if !dialog.state.is_closed() {
                    dialog.load_accounts(cx);
                }
            });
        })
    }

    /// The account drop-down opened: read GCM's github.com accounts once (github.com HTTPS remotes only).
    pub fn load_accounts(&mut self, cx: &mut Context<Self>) {
        if !self.show_github_accounts(cx) || self.accounts_loaded || self.is_loading_accounts {
            return;
        }
        self.account_read += 1;
        let generation = self.account_read;
        self.account_cancel.cancel();
        let cancel = Cancel::new();
        self.account_cancel = cancel.clone();
        self.is_loading_accounts = true;
        let git = self.host.git(cx);
        cx.notify();
        self.account_task = cx.spawn(async move |this, cx| {
            let result = async {
                let git = git.await;
                cx.background_executor()
                    .spawn(crate::threading::guarded_read(async move { git.list_github_accounts(&cancel) }))
                    .await
                    .ok()
            }
            .await;
            let _ = this.update(cx, |dialog, cx| {
                if generation != dialog.account_read {
                    return;
                }
                if let Some(accounts) = result
                    && !dialog.state.is_closed()
                {
                    dialog.account_choices = accounts;
                    dialog.accounts_loaded = true;
                }
                dialog.is_loading_accounts = false;
                cx.notify();
            });
        });
    }

    // ------------------------------------------------------------------ loading

    fn load(&mut self, cx: &mut Context<Self>) {
        let host = self.host.clone();
        let entry = self.entry.clone();
        self.run_work(
            "Loading the saved remote URL and authentication…".into(),
            false,
            false,
            cx,
            async move |this, cx, work| {
                let git = cx.update(|cx| host.git(cx)).await;
                let session = this.read_with(cx, |_, cx| host.shell.session(cx))?;
                let reuse = session.filter(|session| {
                    PathKeys::same(
                        Some(&session.location.common_directory.to_string_lossy()),
                        Some(&entry.common_directory),
                    )
                });
                let known = this.read_with(cx, |dialog, _| dialog.path.clone())?;
                let path = match (&reuse, known) {
                    (Some(_), known) => known,
                    (None, Some(path)) => Some(path),
                    (None, None) => {
                        // A repository that is not open: its checkout if it still exists, else the main checkout (on
                        // a worker, so a slow or missing drive never holds the dialog back).
                        let (checkout, main) = (entry.checkout_path.clone(), entry.main_path.clone());
                        let chosen = cx
                            .background_executor()
                            .spawn(crate::threading::caught(async move {
                                if Path::new(&checkout).is_dir() { checkout } else { main }
                            }))
                            .await?;
                        this.update(cx, |dialog, cx| {
                            dialog.path = Some(chosen.clone());
                            dialog.state.subtitle = Some(chosen.clone().into());
                            cx.notify();
                        })?;
                        Some(chosen)
                    }
                };
                let location = match reuse {
                    Some(session) => session.location,
                    None => {
                        let (opener, path) = (git.clone(), path.unwrap_or_default());
                        cx
                            .background_executor()
                            .spawn(crate::threading::guarded_read(async move { opener.open(Path::new(&path)) }))
                            .await?
                    }
                };
                if !PathKeys::same(Some(&location.common_directory.to_string_lossy()), Some(&entry.common_directory)) {
                    return Err(anyhow::Error::new(GitError {
                        message: "This path belongs to a different repository. Add that checkout to the registry to edit its remote."
                            .into(),
                        exit_code: 1,
                    }));
                }
                // Under the built-in engine: the drive and Git's own speed-ups, for Refresh from file changes.
                if this.read_with(cx, |dialog, _| dialog.refresh_offered())? {
                    let (reader, place) = (git.clone(), location.clone());
                    let state = cx
                        .background_executor()
                        .spawn(crate::threading::guarded_read(async move { reader.read_native_refresh(&place) }))
                        .await;
                    this.update(cx, |dialog, cx| {
                        dialog.native_refresh = state.ok();
                        cx.notify();
                    })?;
                }
                let (lister, place) = (git.clone(), location.clone());
                let (names, unusable) = cx
                    .background_executor()
                    .spawn(crate::threading::guarded_read(async move {
                        lister.list_remotes(&place).and_then(|n| Ok((n, lister.unusable_remotes(&place)?)))
                    }))
                    .await?;
                let preferred = names.iter().find(|name| name.as_str() == "origin").or_else(|| names.first()).cloned();
                let (git_for_state, location_for_state) = (git.clone(), location.clone());
                this.update(cx, |dialog, cx| {
                    dialog.git = Some(git_for_state);
                    dialog.repository = Some(location_for_state);
                    dialog.remotes = names.iter().map(|name| RemoteChoice { name: name.clone(), is_new: false }).collect();
                    dialog.remotes.push(RemoteChoice { name: String::new(), is_new: true });
                    dialog.unusable_remotes = unusable;
                    dialog.selected_remote = Some(match &preferred {
                        Some(preferred) => {
                            dialog.remotes.iter().position(|item| &item.name == preferred && !item.is_new).unwrap_or(0)
                        }
                        None => dialog.remotes.len() - 1,
                    });
                    if preferred.is_none() {
                        // R32: with no remotes, it offers "origin" for an add.
                        dialog.new_remote_name = "origin".into();
                        dialog.start_new_remote(cx);
                    }
                    cx.notify();
                })?;
                let preferred = this.read_with(cx, |dialog, _| {
                    dialog.selected_remote().filter(|remote| !remote.is_new).map(|remote| remote.name.clone())
                })?;
                if let Some(preferred) = preferred {
                    read_remote_core(&this, cx, git, location, preferred, work.cancel).await?;
                }
                Ok(None)
            },
        );
    }

    fn read_remote(&mut self, name: String, cx: &mut Context<Self>) {
        let (Some(git), Some(repository)) = (self.git.clone(), self.repository.clone()) else { return };
        self.run_work(
            "Loading the saved remote URL and authentication…".into(),
            false,
            true,
            cx,
            async move |this, cx, work| {
                read_remote_core(&this, cx, git, repository, name, work.cancel).await?;
                Ok(None)
            },
        );
    }

    fn start_new_remote(&mut self, cx: &mut Context<Self>) {
        self.remote_cancel.cancel();
        self.remote_read += 1;
        self.saved_remote = None;
        self.saved_authentication = None;
        self.sign_in = RepositorySignIn::default();
        self.own_sign_in = false;
        self.authentication.update(cx, |fields, cx| fields.set_value(None, cx));
        self.set_url("", cx);
        self.account.clear();
        self.is_ready = self.repository.is_some();
        cx.notify();
    }

    // ------------------------------------------------------------------ work (remote read, check, website)

    /// Runs remote work with the dialog's progress and Cancel. `tracked` work also appears in the status row (a
    /// connection check can wait for a sign-in). `replace` cancels running work first (switching remotes);
    /// otherwise a second request while one runs is ignored.
    fn run_work<F>(&mut self, caption: String, tracked: bool, replace: bool, cx: &mut Context<Self>, action: F)
    where
        F: AsyncFnOnce(WeakEntity<Self>, &mut AsyncApp, WorkContext) -> anyhow::Result<Option<String>> + 'static,
    {
        if self.state.is_closed() {
            return;
        }
        if self.work.is_some() {
            if !replace {
                return;
            }
            self.cancel_work(cx);
        }
        self.work_ids += 1;
        let id = self.work_ids;
        let link = self.lifetime.child();
        let token = link.token().clone();
        let handle = if tracked {
            self.host
                .operations
                .update(cx, |tracker, cx| {
                    tracker.start_linked(caption.clone(), OperationOptions::READ, Some(&token), cx)
                })
                .ok()
        } else {
            None
        };
        // The dialog's status follows the tracked operation ("Waiting for sign-in…" after 2 s).
        let follow = handle.as_ref().map(|handle| {
            let (operation, caption) = (handle.id(), caption.clone());
            cx.observe(&self.host.operations, move |dialog, tracker, cx| {
                let text = tracker.read(cx).get(operation).filter(|op| op.is_running()).map(|op| op.text().to_string());
                if let Some(text) = text
                    && dialog.work.as_ref().is_some_and(|work| work.id == id)
                    && dialog.status.as_deref() != Some(&text)
                    && text != caption
                {
                    dialog.set_status(Some(&text), false, cx);
                }
            })
        });
        self.work = Some(Work { id, cancel: token.clone(), _link: link, _follow: follow });
        self.set_working(true, cx);
        self.can_cancel_work = true;
        // A read behind the dialog (untracked) shows its caption only once it has taken 150 ms, so a quick load never
        // flashes; a check the user started shows at once.
        self.set_status(if tracked { Some(&caption) } else { None }, false, cx);
        let reveal = (!tracked).then(|| {
            let caption = caption.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PROGRESS_DELAY).await;
                let _ = this.update(cx, |dialog, cx| {
                    if dialog.work.as_ref().is_some_and(|work| work.id == id) && !dialog.state.is_closed() {
                        dialog.set_status(Some(&caption), false, cx);
                    }
                });
            })
        });
        let operations = self.host.operations.clone();
        let ends_an_operation = handle.is_some();
        let task = cx.spawn(async move |this, cx| {
            let context = WorkContext {
                id,
                cancel: handle.as_ref().map_or_else(|| token.clone(), |h| h.cancel().clone()),
                handle: handle.clone(),
            };
            let result = action(this.clone(), cx, context).await;
            drop(reveal);
            if let Some(operation) = handle.as_ref().map(OperationHandle::id) {
                operations.update(cx, |tracker, cx| match &result {
                    Ok(notice) => tracker.complete(operation, notice.clone().map(Into::into), Vec::new(), cx),
                    Err(error) if is_cancelled(error) => tracker.cancelled(operation, cx),
                    Err(error) => tracker.fail_with(operation, error, cx),
                });
            }
            let _ = this.update(cx, |dialog, cx| {
                let current = dialog.work.as_ref().is_some_and(|work| work.id == id);
                match &result {
                    Ok(_) => {
                        if dialog.status.as_deref() == Some(caption.as_str())
                            || dialog.status.as_deref() == Some(SignInWatch::TEXT)
                        {
                            dialog.set_status(None, false, cx);
                        }
                    }
                    Err(error) if is_cancelled(error) => {
                        if !dialog.state.is_closed() && current {
                            dialog.set_status(Some("Cancelled"), false, cx);
                        }
                    }
                    Err(error) => {
                        if !dialog.state.is_closed() {
                            dialog.set_status(Some(&OperationError::from_error(error, None).summary), true, cx);
                        }
                    }
                }
                if current {
                    dialog.work = None;
                    dialog.set_working(false, cx);
                    dialog.can_cancel_work = false;
                }
                cx.notify();
            });
        });
        // The task that ends a tracked operation is not the dialog's: closing the dialog, or other work in this one's
        // place, cancels it and must not drop it before it has said how it ended.
        if ends_an_operation {
            task.detach();
            self.work_task = Task::ready(());
        } else {
            self.work_task = task;
        }
    }

    fn set_working(&mut self, working: bool, cx: &mut Context<Self>) {
        if self.is_working == working {
            return;
        }
        self.is_working = working;
        // R32: while a cancellable remote operation runs, Save stores only alias and identity.
        self.state.primary_text = if working { "Save alias and identity" } else { "Save" }.into();
        self.authentication.update(cx, |fields, cx| fields.set_enabled(!working, cx));
        cx.notify();
    }

    fn set_status(&mut self, text: Option<&str>, error: bool, cx: &mut Context<Self>) {
        self.status = text.map(String::from);
        self.status_is_error = error;
        cx.notify();
    }

    // ------------------------------------------------------------------ helpers

    fn reset_accounts(&mut self) {
        self.account_cancel.cancel();
        self.account_read += 1;
        self.account_task = Task::ready(());
        self.accounts_loaded = false;
        self.is_loading_accounts = false;
    }

    fn effective_account(&self, cx: &App) -> String {
        if self.authentication.read(cx).uses_https_account() && RemoteUrls::is_https(self.real_url()) {
            return self.account.trim().to_string();
        }
        // (an address without encryption has no field for the account: the one it names stays as long as the address does)
        match &self.saved_remote {
            Some(saved) if saved.url == self.real_url() && saved.url.starts_with("http://") => saved.account.clone(),
            _ => String::new(),
        }
    }

    fn remote_problem(&self, cx: &App) -> Option<String> {
        let remote = self.selected_remote()?;
        if remote.is_new
            && let Some(reason) = self.write_blocked(WriteKind::SaveRemote)
        {
            return Some(reason);
        }
        if remote.is_new
            && !self.url.trim().is_empty()
            && let Some(name) = self.check_remote_name(&self.new_remote_name)
        {
            return Some(name);
        }
        if !remote.is_new && self.saved_remote.is_some() && self.url.trim().is_empty() {
            return Some("Enter a repository URL.".into());
        }
        self.authentication.read(cx).validation_error()
    }

    fn check_remote_name(&self, name: &str) -> Option<String> {
        if name.is_empty() {
            return Some("Enter a remote name.".into());
        }
        let mut chars = name.chars();
        let first = chars.next().unwrap_or(' ');
        let valid = (first.is_ascii_alphanumeric() || first == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'));
        if !valid || name.contains("..") || name.ends_with(".lock") {
            return Some("Use letters, digits, '.', '_', '-' or '/' for the remote name.".into());
        }
        if self.remotes.iter().any(|item| !item.is_new && item.name == name) {
            return Some(format!("A remote named {name} already exists."));
        }
        None
    }

    fn profiles(&self, cx: &App) -> Vec<GitIdentity> {
        match &self.identity_edits {
            Some(edits) => edits.profiles(),
            None => self.host.settings.read(cx).current().author_profiles.clone(),
        }
    }

    /// Automatic, App default (named with the current default), then the profiles. Returns the choice for
    /// `selected` (the first when it is not listed) and always hands the view the new list.
    fn rebuild_identity_choices(&mut self, selected: &RepositoryIdentityChoice, cx: &App) -> IdentityChoice {
        let settings = self.host.settings.read(cx).current();
        let mut fallback = CommitIdentities::default_identity(settings);
        if let (Some(edits), Some(current)) = (&self.identity_edits, &fallback) {
            fallback = edits.updated(Some(current));
        }
        let mut choices = vec![
            IdentityChoice::new(
                CommitIdentities::AUTOMATIC_CAPTION,
                RepositoryIdentityChoice::Automatic,
                Some("Git's worktree and repository configuration, then the app default"),
            ),
            IdentityChoice::new(
                match &fallback {
                    None => "App default (none set)".to_string(),
                    Some(identity) => format!("App default · {}", CommitIdentities::caption(identity)),
                },
                RepositoryIdentityChoice::AppDefault,
                Some("Follows the default identity in Settings"),
            ),
        ];
        let mut seen: Vec<GitIdentity> = Vec::new();
        for profile in self.profiles(cx).into_iter().filter(GitIdentity::is_complete) {
            if !seen.contains(&profile) {
                choices.push(IdentityChoice::new(
                    CommitIdentities::caption(&profile),
                    RepositoryIdentityChoice::profile(profile.clone()),
                    None,
                ));
                seen.push(profile);
            }
        }
        if let RepositoryIdentityChoice::Profile(kept) = selected
            && choices.iter().all(|choice| &choice.choice != selected)
        {
            choices.push(IdentityChoice::new(
                CommitIdentities::caption(kept),
                selected.clone(),
                Some("Saved for this repository"),
            ));
        }
        let chosen = choices.iter().find(|choice| &choice.choice == selected).unwrap_or(&choices[0]).clone();
        self.identity_choices = choices;
        chosen
    }

    fn save_preferences(&mut self, cx: &mut Context<Self>) {
        let alias = self.alias.clone();
        let choice = self.identity.choice.clone();
        let edits = self.identity_edits.clone();
        let common = self.entry.common_directory.clone();
        // On a network drive the box is shown unticked and cannot change: what was saved stays.
        let refresh = (self.refresh_offered() && self.can_change_refresh()).then_some(self.refresh_from_changes);
        self.host.settings.update(cx, |store, cx| {
            store.update_in(cx, |settings| {
                if let Some(edits) = &edits {
                    edits.apply_to(settings);
                }
                RepositoryPreferences::set_alias(settings, &common, Some(&alias));
                CommitIdentities::set_choice(settings, &common, choice);
                if let Some(on) = refresh {
                    RepositoryPreferences::set_refresh_from_file_changes(settings, &common, on);
                }
            })
        });
    }

    /// The end of a save: preferences, the notice, the shell's refresh and the speed-up change.
    fn finish_save(&mut self, cx: &mut Context<Self>) {
        self.save_preferences(cx);
        self.host.operations.update(cx, |operations, cx| {
            operations.show_notice(Some("Repository settings saved".into()), Vec::new(), cx)
        });
        let common = self.entry.common_directory.clone();
        self.host.shell.repository_saved(&common, cx);
        self.apply_speed_up_after_save(cx);
    }
}

/// C#: `Normalized`.
fn normalized(authentication: Option<&GitAuthentication>) -> Option<GitAuthentication> {
    match authentication {
        None => None,
        Some(a) if a.kind == GitAuthenticationKind::GitDefaults => None,
        Some(a) => Some(RemoteAuthenticationStore::normalize(a)),
    }
}

/// Reads one remote's saved state into the dialog (the latest read wins). C#: `ReadRemoteCoreAsync`.
async fn read_remote_core(
    this: &WeakEntity<RepositorySettingsDialog>,
    cx: &mut AsyncApp,
    git: Git,
    repository: RepositoryLocation,
    name: String,
    cancel: Cancel,
) -> anyhow::Result<()> {
    let (generation, token) = this.update(cx, |dialog, cx| {
        dialog.remote_cancel.cancel();
        dialog.remote_read += 1;
        let token = Cancel::new();
        dialog.remote_cancel = token.clone();
        dialog.is_ready = false;
        dialog.saved_remote = None;
        dialog.sign_in = RepositorySignIn::default();
        dialog.own_sign_in = false;
        dialog.saved_authentication = RemoteAuthenticationStore::get(
            dialog.host.settings.read(cx).current(),
            &repository.common_directory.to_string_lossy(),
            &name,
        );
        let saved = dialog.saved_authentication.clone();
        dialog.authentication.update(cx, |fields, cx| fields.set_value(saved.as_ref(), cx));
        cx.notify();
        (dialog.remote_read, token)
    })?;
    let (reader, place, which) = (git, repository.clone(), name.clone());
    let (remote, sign_in) = cx
        .background_executor()
        .spawn(crate::threading::guarded_read(async move {
            let remote = reader.get_remote(&place, &which)?;
            // (only the configuration is read here, never the password store)
            let sign_in = reader.repository_sign_in(&place, &which).unwrap_or_default();
            anyhow::Ok((remote, sign_in))
        }))
        .await?;
    if cancel.is_cancelled() || token.is_cancelled() {
        return Err(anyhow::Error::new(sgd_core::Cancelled));
    }
    this.update(cx, |dialog, cx| {
        if generation != dialog.remote_read
            || dialog.selected_remote().map(|remote| remote.name.as_str()) != Some(name.as_str())
        {
            return;
        }
        dialog.url = sgd_core::shown_address(&remote.url);
        let url = remote.url.clone();
        dialog.authentication.update(cx, |fields, cx| fields.set_url(url, cx));
        dialog.account = remote.account.clone();
        dialog.saved_remote = Some(remote);
        dialog.own_sign_in = sign_in.apart;
        dialog.sign_in = sign_in;
        dialog.tell_where_it_asks(cx);
        dialog.reset_accounts();
        dialog.is_ready = true;
        cx.notify();
    })?;
    Ok(())
}

impl EventEmitter<DialogEvent> for RepositorySettingsDialog {}

impl DialogModel for RepositorySettingsDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, cx: &App) -> bool {
        !self.state.is_busy() && (self.is_working || !self.is_ready || self.remote_problem(cx).is_none())
    }

    fn on_accepting(&mut self, cancel: &Cancel, cx: &mut Context<Self>) -> Accepting {
        let alias_only = self.is_working || !self.is_ready || self.repository.is_none() || self.git.is_none();
        let (Some(remote), false) = (self.selected_remote().cloned(), alias_only) else {
            self.finish_save(cx);
            return Accepting::Close;
        };
        let (Some(git), Some(repository)) = (self.git.clone(), self.repository.clone()) else {
            self.finish_save(cx);
            return Accepting::Close;
        };
        let url = self.real_url().to_string();
        let name = if remote.is_new { self.new_remote_name.clone() } else { remote.name.clone() };
        let account = self.effective_account(cx);
        let authentication = self.authentication.read(cx).value();
        let apart = self.own_sign_in;
        let former = self.sign_in.clone();
        let changed = if apart != former.apart && self.offers_own_sign_in(cx) && !url.is_empty() {
            true
        } else if remote.is_new {
            !url.is_empty()
        } else {
            match &self.saved_remote {
                None => true,
                Some(saved) => {
                    saved.url != url
                        || saved.account != account
                        || authentication != normalized(self.saved_authentication.as_ref())
                }
            }
        };
        if !changed {
            self.finish_save(cx);
            return Accepting::Close;
        }
        if url.is_empty() {
            self.state.error = Some("Enter a repository URL.".into());
            return Accepting::Stay;
        }
        if remote.is_new
            && let Some(problem) = self.check_remote_name(&name)
        {
            self.state.error = Some(problem);
            return Accepting::Stay;
        }
        self.state.set_busy_text(Some("Saving the remote…".into()));
        let check = self.authentication.update(cx, |fields, cx| fields.check(cancel, cx));
        let saved_remote = self.saved_remote.clone();
        let store = password_store_name(self.host.os());
        Accepting::Wait(cx.spawn(async move |this, cx| {
            if let Some(problem) = check.await? {
                this.update(cx, |dialog, cx| {
                    dialog.state.error = Some(problem);
                    cx.notify();
                })?;
                return Ok(false);
            }
            let mut updated = Remote { name, url, account };
            // Taken back before the remote is written: when the store does not let the sign-in go, nothing changes.
            if former.apart && !apart {
                let (writer, place, which) = (git.clone(), repository.clone(), remote.name.clone());
                let removed = cx
                    .background_executor()
                    .spawn(crate::threading::guarded(
                        async move { writer.set_repository_sign_in(&place, &which, false) },
                    ))
                    .await;
                if let Err(error) = removed {
                    this.update(cx, |dialog, cx| {
                        dialog.state.error = Some(format!("{error:#}"));
                        cx.notify();
                    })?;
                    return Ok(false);
                }
            }
            let rewritten = remote.is_new || saved_remote.as_ref() != Some(&updated);
            if rewritten {
                let (writer, place, written, add) = (git.clone(), repository.clone(), updated.clone(), remote.is_new);
                // (the sign-in below is kept under the name that the remote has in the repository)
                updated.name = cx
                    .background_executor()
                    .spawn(crate::threading::guarded(async move {
                        let name = writer.remote_name(&place, &written.name, add);
                        writer.save_remote(&place, &written, add).map(|()| name)
                    }))
                    .await?;
            }
            let mut notice = None;
            if apart {
                // (an address on another server has no marker yet)
                let (writer, place, which) = (git.clone(), repository.clone(), updated.name.clone());
                cx.background_executor()
                    .spawn(crate::threading::guarded(
                        async move { writer.set_repository_sign_in(&place, &which, true) },
                    ))
                    .await?;
                if rewritten && former.apart {
                    let (writer, place) = (git.clone(), repository.clone());
                    let removed = cx
                        .background_executor()
                        .spawn(crate::threading::guarded(async move { writer.forget_former_sign_in(&place, &former) }))
                        .await;
                    notice = removed.err().map(|reason| {
                        format!(
                            "The sign-in saved for the former address or account could not be removed from {store} \
                             ({reason:#}). This repository does not use it any more; you can remove it there."
                        )
                    });
                }
            }
            this.update(cx, |dialog, cx| {
                let common = repository.common_directory.to_string_lossy().into_owned();
                let stored = authentication.clone();
                dialog.host.settings.update(cx, |store, cx| {
                    store.update_in(cx, |settings| {
                        RemoteAuthenticationStore::set(settings, &common, &updated.name, stored.as_ref())
                    })
                });
                dialog.saved_remote = Some(updated);
                dialog.saved_authentication = authentication;
                dialog.finish_save(cx);
                if let Some(notice) = notice {
                    dialog
                        .host
                        .operations
                        .update(cx, |operations, cx| operations.show_notice(Some(notice.into()), Vec::new(), cx));
                }
            })?;
            Ok(true)
        }))
    }

    fn on_closed(&mut self, _accepted: bool, cx: &mut Context<Self>) {
        cancel_off_ui(self.lifetime.clone(), cx);
        self.cancel_work(cx);
        cancel_off_ui(self.remote_cancel.clone(), cx);
        cancel_off_ui(self.account_cancel.clone(), cx);
    }
}
