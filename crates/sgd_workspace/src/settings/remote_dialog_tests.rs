//! Tests the C# suite does not have for the pieces the settings dialogs are made of: the authentication fields, the
//! GitHub accounts dialog (over a fake Git Credential Manager) and Repository settings' remote section (over a
//! disposable repository with a private Git configuration and local paths as remotes; no network).
//!
//! Everything here is simulated or local: no sign-in, key, agent or network host is touched. Tests that need Git skip
//! themselves when it is not installed.

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui::{AppContext as _, Entity, TestAppContext};
use sgd_core::{Cancel, GitError};

use super::github_accounts_dialog::{GitHubAccounts, GitHubAccountsDialog};
use super::settings_dialog_tests::{current_is, entry_for};
use super::test_host::TestHost;
use super::*;
use crate::dialogs::{ConfirmationDialog, DialogActions as _, DialogDefault, DialogModel};
use crate::platform::OsFamily;
use crate::platform::ToolDiscovery;
use crate::platform::fake_probe::FakeProbe;

const WIN_SSH: &str = r"C:\Windows\System32\OpenSSH\ssh.exe";
const WIN_KEY: &str = r"C:\Users\alex\.ssh\id_ed25519";

fn fields_with(probe: FakeProbe, host: &TestHost, cx: &mut TestAppContext) -> Entity<AuthenticationFields> {
    let discovery = Arc::new(ToolDiscovery::new(Arc::new(probe)));
    let picker = host.picker.clone();
    cx.new(|_| AuthenticationFields::new(discovery, Rc::new(|_| None), Some(picker)))
}

fn windows_probe() -> FakeProbe {
    FakeProbe::new(OsFamily::Windows).with_files([WIN_SSH, WIN_KEY]).with_pipes(["openssh-ssh-agent"])
}

// ---------------------------------------------------------------------- authentication fields

#[gpui::test]
async fn choosing_the_agent_fills_the_client_and_describes_the_agent(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let fields = fields_with(windows_probe(), &host, cx);
    fields.update(cx, |fields, cx| fields.set_mode(AuthenticationMode::OPEN_SSH_AGENT, cx));
    cx.run_until_parked();
    fields.read_with(cx, |fields, _| {
        assert_eq!(fields.client_path(), WIN_SSH);
        assert!(fields.show_client() && !fields.show_key());
        assert_eq!(fields.client_label(), "SSH client");
        assert!(fields.detection_ok());
        assert_eq!(fields.detection_text(), Some("The Windows OpenSSH Authentication Agent service is running."));
        assert_eq!(
            fields.value(),
            Some(GitAuthentication {
                kind: GitAuthenticationKind::OpenSshAgent,
                client_path: Some(WIN_SSH.into()),
                key_path: None
            })
        );
    });
}

#[gpui::test]
async fn the_key_mode_asks_for_a_key_and_checks_the_file(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let fields = fields_with(windows_probe(), &host, cx);
    fields.update(cx, |fields, cx| fields.set_mode(AuthenticationMode::OPEN_SSH_KEY, cx));
    cx.run_until_parked();
    assert_eq!(
        fields.read_with(cx, |fields, _| fields.validation_error()).as_deref(),
        Some("Choose the private key file.")
    );
    fields.update(cx, |fields, cx| fields.set_key_path(r"C:\nope", cx));
    cx.run_until_parked();
    assert_eq!(
        fields.read_with(cx, |fields, _| fields.validation_error()).as_deref(),
        Some("Choose an existing private key file.")
    );
    fields.update(cx, |fields, cx| fields.set_key_path(WIN_KEY, cx));
    cx.run_until_parked();
    assert_eq!(fields.read_with(cx, |fields, _| fields.validation_error()), None);
}

#[gpui::test]
async fn a_saved_mode_is_shown_without_changing_it_and_the_url_must_fit(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let fields = fields_with(windows_probe(), &host, cx);
    let saved = GitAuthentication {
        kind: GitAuthenticationKind::OpenSshKey,
        client_path: Some(r"C:\kept\ssh.exe".into()),
        key_path: Some(r"C:\kept\id".into()),
    };
    fields.update(cx, |fields, cx| fields.set_value(Some(&saved), cx));
    cx.run_until_parked();
    fields.read_with(cx, |fields, _| {
        assert_eq!(fields.mode(), AuthenticationMode::OPEN_SSH_KEY);
        assert_eq!(fields.client_path(), r"C:\kept\ssh.exe"); // nothing auto-filled over a saved value
        assert_eq!(fields.value(), Some(saved.clone()));
    });

    fields.update(cx, |fields, cx| {
        fields.set_value(None, cx);
        fields.set_mode(AuthenticationMode::HTTPS_GCM, cx);
        fields.set_url("git@github.com:a/b.git", cx);
    });
    assert_eq!(
        fields.read_with(cx, |fields, _| fields.validation_error()).as_deref(),
        Some("Choose an HTTPS URL for Git Credential Manager.")
    );
    fields.update(cx, |fields, cx| fields.set_url("https://github.com/a/b.git", cx));
    fields.read_with(cx, |fields, _| {
        assert_eq!(fields.validation_error(), None);
        assert!(fields.uses_https_account());
    });
}

#[gpui::test]
async fn the_pickers_fill_the_paths_and_a_cancelled_one_changes_nothing(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let fields = fields_with(windows_probe(), &host, cx);
    fields.update(cx, |fields, cx| fields.set_mode(AuthenticationMode::OPEN_SSH_KEY, cx));
    cx.run_until_parked();
    *host.picker.answer.borrow_mut() = Some(r"C:\picked\id".into());
    fields.update(cx, |fields, cx| fields.browse_key(cx));
    cx.run_until_parked();
    assert_eq!(fields.read_with(cx, |fields, _| fields.key_path().to_string()), r"C:\picked\id");
    *host.picker.answer.borrow_mut() = None;
    fields.update(cx, |fields, cx| fields.browse_key(cx));
    cx.run_until_parked();
    assert_eq!(fields.read_with(cx, |fields, _| fields.key_path().to_string()), r"C:\picked\id");
    assert_eq!(*host.picker.asked.borrow(), ["Choose the private key file", "Choose the private key file"]);
}

#[gpui::test]
async fn check_resolves_to_the_first_problem_for_the_url(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let fields = fields_with(windows_probe(), &host, cx);
    fields.update(cx, |fields, cx| {
        fields.set_mode(AuthenticationMode::OPEN_SSH_AGENT, cx);
        fields.set_url("https://github.com/a/b.git", cx);
    });
    cx.run_until_parked();
    let cancel = Cancel::new();
    let problem = fields.update(cx, |fields, cx| fields.check(&cancel, cx)).await.unwrap();
    assert_eq!(problem.as_deref(), Some("Choose an SSH URL for this authentication method."));
    fields.update(cx, |fields, cx| fields.set_url("git@github.com:a/b.git", cx));
    let problem = fields.update(cx, |fields, cx| fields.check(&cancel, cx)).await.unwrap();
    assert_eq!(problem, None);
}

// ---------------------------------------------------------------------- GitHub accounts

struct FakeAccounts {
    version: Mutex<Result<String, String>>,
    accounts: Mutex<Vec<String>>,
    signing_in: Mutex<Result<Option<String>, ()>>,
    forgotten: Mutex<Vec<String>>,
}

impl FakeAccounts {
    fn new(accounts: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            version: Mutex::new(Ok("2.6.1 (fake)".into())),
            accounts: Mutex::new(accounts.iter().map(ToString::to_string).collect()),
            signing_in: Mutex::new(Ok(None)),
            forgotten: Mutex::new(Vec::new()),
        })
    }
}

impl GitHubAccounts for FakeAccounts {
    fn version(&self, _cancel: &Cancel) -> anyhow::Result<String> {
        self.version.lock().unwrap().clone().map_err(|message| anyhow::Error::new(GitError { message, exit_code: 1 }))
    }

    fn list(&self, _cancel: &Cancel) -> anyhow::Result<Vec<String>> {
        Ok(self.accounts.lock().unwrap().clone())
    }

    fn sign_in(&self, cancel: &Cancel) -> anyhow::Result<()> {
        match self.signing_in.lock().unwrap().clone() {
            Ok(added) => {
                if let Some(added) = added {
                    self.accounts.lock().unwrap().push(added);
                }
                Ok(())
            }
            // The user pressed Cancel while the browser was open.
            Err(()) => {
                cancel.cancel();
                Err(anyhow::Error::new(sgd_core::Cancelled))
            }
        }
    }

    fn forget(&self, account: &str) -> anyhow::Result<()> {
        self.forgotten.lock().unwrap().push(account.to_string());
        self.accounts.lock().unwrap().retain(|saved| saved != account);
        Ok(())
    }
}

fn open_accounts(
    host: &TestHost,
    fake: &Arc<FakeAccounts>,
    cx: &mut TestAppContext,
) -> (Entity<GitHubAccountsDialog>, crate::dialogs::Completion) {
    let settings_host = host.host.clone();
    let backend: Arc<dyn GitHubAccounts> = fake.clone();
    let dialog = cx.new(|cx| GitHubAccountsDialog::new(settings_host, Some(backend), cx));
    let shown = host.show(&dialog, cx);
    cx.run_until_parked();
    (dialog, shown)
}

#[gpui::test]
async fn the_accounts_dialog_lists_the_saved_accounts(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let fake = FakeAccounts::new(&["alex", "alex-work"]);
    let (dialog, shown) = open_accounts(&host, &fake, cx);
    dialog.read_with(cx, |dialog, _| {
        assert!(dialog.is_available());
        assert_eq!(dialog.accounts(), ["alex", "alex-work"]);
        assert_eq!(dialog.selected_account(), Some("alex"));
        assert_eq!(dialog.status(), "2 saved GitHub accounts");
        assert!(!dialog.status_is_error());
        assert!(dialog.manager_path().unwrap().starts_with("Git Credential Manager 2.6.1"));
        assert!(dialog.can_sign_in() && dialog.can_forget());
        assert_eq!(dialog.dialog().title.to_string(), "GitHub accounts");
        assert!(!dialog.dialog().has_cancel());
    });
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
}

#[gpui::test]
async fn a_missing_credential_manager_is_said_and_nothing_can_be_done(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let fake = FakeAccounts::new(&[]);
    *fake.version.lock().unwrap() = Err("git: 'credential-manager' is not a git command.".into());
    let (dialog, shown) = open_accounts(&host, &fake, cx);
    dialog.read_with(cx, |dialog, _| {
        assert!(!dialog.is_available());
        assert!(dialog.status_is_error());
        assert!(dialog.status().starts_with("Git Credential Manager was not found."), "{}", dialog.status());
        assert!(!dialog.can_sign_in() && !dialog.can_forget());
    });
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
}

#[gpui::test]
async fn signing_in_is_a_tracked_operation_that_ends_with_a_notice_and_a_fresh_list(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let fake = FakeAccounts::new(&["alex"]);
    let (dialog, shown) = open_accounts(&host, &fake, cx);
    *fake.signing_in.lock().unwrap() = Ok(Some("alex-new".into()));
    dialog.update(cx, |dialog, cx| dialog.sign_in(cx));
    cx.run_until_parked();
    assert_eq!(host.notice(cx).as_deref(), Some("Signed in to GitHub"));
    dialog.read_with(cx, |dialog, _| {
        assert_eq!(dialog.accounts(), ["alex", "alex-new"]);
        assert!(!dialog.is_working() && !dialog.is_signing_in());
    });
    assert!(!host.host.operations.read_with(cx, |tracker, _| tracker.is_busy()));

    // The user cancels the browser sign-in: the dialog says so and the tracker shows no error.
    *fake.signing_in.lock().unwrap() = Err(());
    dialog.update(cx, |dialog, cx| dialog.sign_in(cx));
    cx.run_until_parked();
    assert_eq!(dialog.read_with(cx, |dialog, _| dialog.status().to_string()), "Cancelled");
    assert!(!host.host.operations.read_with(cx, |tracker, _| tracker.has_error()));
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
}

#[gpui::test]
async fn forgetting_an_account_asks_naming_it_and_defaults_to_keep(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let fake = FakeAccounts::new(&["alex", "alex-work"]);
    let (dialog, shown) = open_accounts(&host, &fake, cx);
    dialog.update(cx, |dialog, cx| dialog.select_account(Some("alex-work"), cx));

    let forgetting = cx.update(|cx| GitHubAccountsDialog::forget(&dialog, cx));
    cx.run_until_parked();
    let confirm = current_is::<ConfirmationDialog>(&host, cx).expect("a confirmation is shown");
    confirm.read_with(cx, |confirm, _| {
        assert_eq!(confirm.dialog().title.to_string(), "Forget GitHub account?");
        assert_eq!(confirm.target.as_ref().map(ToString::to_string).as_deref(), Some("alex-work · github.com"));
        assert_eq!(confirm.dialog().primary_text.to_string(), "Forget account");
        assert_eq!(confirm.dialog().default_button(), DialogDefault::Cancel);
    });
    cx.update(|cx| confirm.activate_default(cx)); // Enter keeps it
    forgetting.await;
    assert!(fake.forgotten.lock().unwrap().is_empty());

    let forgetting = cx.update(|cx| GitHubAccountsDialog::forget(&dialog, cx));
    cx.run_until_parked();
    let confirm = current_is::<ConfirmationDialog>(&host, cx).unwrap();
    cx.update(|cx| confirm.accept(cx));
    forgetting.await;
    cx.run_until_parked();
    assert_eq!(*fake.forgotten.lock().unwrap(), ["alex-work"]);
    assert_eq!(host.notice(cx).as_deref(), Some("Forgot alex-work on github.com"));
    assert_eq!(dialog.read_with(cx, |dialog, _| dialog.accounts().to_vec()), ["alex"]);
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
}

// ---------------------------------------------------------------------- Repository settings' remote section

type Shown = (Entity<RepositorySettingsDialog>, crate::dialogs::Completion);

/// Repository settings for the checkout `directory` (the shell's open checkout), after its reads finished.
fn show_repository(host: &TestHost, directory: &std::path::Path, cx: &mut TestAppContext) -> Shown {
    let location = host.shell.checkout.borrow().as_ref().expect("a checkout is open").location.clone();
    let entry = entry_for(&location, directory);
    host.host.settings.update(cx, |store, cx| {
        store.update_in(cx, |settings| {
            if settings.recent.is_empty() {
                settings.recent.push(entry.clone());
            }
        })
    });
    let settings_host = host.host.clone();
    let dialog = cx.new(|cx| RepositorySettingsDialog::new(settings_host, entry, None, cx));
    let shown = host.show(&dialog, cx);
    cx.run_until_parked();
    (dialog, shown)
}

/// A disposable repository (skipped with `None` when Git is not installed) and its Repository settings.
fn open_repository(host: &TestHost, name: &str, cx: &mut TestAppContext) -> Option<(Shown, std::path::PathBuf)> {
    let (_, _, directory) = host.open_checkout(name)?;
    Some((show_repository(host, &directory, cx), directory))
}

#[gpui::test]
async fn the_remote_is_read_behind_the_dialog_and_its_website_opens_through_the_shell(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let Some(((dialog, shown), directory)) = open_repository(&host, "orchard", cx) else { return };
    // The dialog opened with no remote; add one on the command line and reopen to read it.
    cx.update(|cx| dialog.cancel(cx));
    assert!(!shown.await);
    host.git_cli(&directory, &["remote", "add", "origin", "https://github.com/example/orchard.git"]);
    let (dialog, shown) = show_repository(&host, &directory, cx);

    dialog.read_with(cx, |dialog, cx| {
        assert!(dialog.is_ready());
        assert!(!dialog.is_working());
        assert_eq!(dialog.url(), "https://github.com/example/orchard.git");
        assert_eq!(
            dialog.remotes().iter().map(|remote| remote.caption().to_string()).collect::<Vec<_>>(),
            ["origin", "New remote…"]
        );
        assert!(dialog.has_remote() && dialog.can_check());
        assert!(dialog.show_github_accounts(cx));
    });
    dialog.update(cx, |dialog, cx| dialog.open_website(cx));
    cx.run_until_parked();
    assert_eq!(host.launcher.calls(), ["uri https://github.com/example/orchard"]);
    cx.update(|cx| dialog.cancel(cx));
    assert!(!shown.await);
}

#[gpui::test]
async fn a_connection_check_reports_what_ls_remote_found(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let Some(((dialog, shown), directory)) = open_repository(&host, "orchard", cx) else { return };
    cx.update(|cx| dialog.cancel(cx));
    assert!(!shown.await);
    let upstream = host.root.join("upstream");
    std::fs::create_dir_all(&upstream).unwrap();
    host.git_cli(&upstream, &["init", "--quiet"]);
    let upstream_path = upstream.to_string_lossy().into_owned();
    host.git_cli(&directory, &["remote", "add", "origin", &upstream_path]);
    let (dialog, shown) = show_repository(&host, &directory, cx);

    dialog.update(cx, |dialog, cx| dialog.check_connection(cx));
    cx.run_until_parked();
    dialog.read_with(cx, |dialog, _| {
        assert_eq!(dialog.status(), Some("Connection succeeded"));
        assert!(!dialog.status_is_error());
        assert!(!dialog.is_working());
    });
    assert_eq!(host.notice(cx).as_deref(), Some("Connection succeeded"));

    // Unsaved changes: the check still uses the saved URL and says so.
    dialog.update(cx, |dialog, cx| dialog.set_url(&format!("{upstream_path}-other"), cx));
    assert!(dialog.read_with(cx, |dialog, cx| dialog.has_unsaved_remote_changes(cx)));
    dialog.update(cx, |dialog, cx| dialog.check_connection(cx));
    cx.run_until_parked();
    assert_eq!(
        dialog.read_with(cx, |dialog, _| dialog.status().map(String::from)).as_deref(),
        Some("Connection succeeded with the saved settings. Save to use your changes.")
    );
    cx.update(|cx| dialog.cancel(cx));
    assert!(!shown.await);

    // A remote that does not exist is an error in the dialog and in the status row.
    host.git_cli(&directory, &["remote", "set-url", "origin", &format!("{upstream_path}-missing")]);
    let (dialog, shown) = show_repository(&host, &directory, cx);
    dialog.update(cx, |dialog, cx| dialog.check_connection(cx));
    cx.run_until_parked();
    assert!(dialog.read_with(cx, |dialog, _| dialog.status_is_error() && !dialog.is_working()));
    assert!(host.host.operations.read_with(cx, |tracker, _| tracker.has_error()));
    cx.update(|cx| dialog.cancel(cx));
    assert!(!shown.await);
}

#[gpui::test]
async fn a_new_remote_is_checked_and_added_by_save(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let Some(((dialog, shown), directory)) = open_repository(&host, "orchard", cx) else { return };
    dialog.read_with(cx, |dialog, _| {
        // With no remotes the dialog offers "origin" for an add.
        assert!(dialog.is_new_remote());
        assert_eq!(dialog.new_remote_name(), "origin");
        assert!(dialog.is_ready());
    });
    let upstream = host.root.join("upstream");
    std::fs::create_dir_all(&upstream).unwrap();
    let upstream_path = upstream.to_string_lossy().into_owned();
    dialog.update(cx, |dialog, cx| {
        dialog.set_new_remote_name("bad name", cx);
        dialog.set_url(&upstream_path, cx);
    });
    assert!(dialog.read_with(cx, |dialog, _| dialog.remote_name_error()).is_some());
    assert!(!cx.update(|cx| dialog.read(cx).can_accept(cx)));
    dialog.update(cx, |dialog, cx| dialog.set_new_remote_name("origin", cx));
    assert!(cx.update(|cx| dialog.read(cx).can_accept(cx)));
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
    assert_eq!(host.git_cli(&directory, &["remote", "get-url", "origin"]), upstream_path);
    assert!(host.current_settings(cx).remote_authentications.is_empty()); // Git defaults is stored as nothing
    assert_eq!(host.notice(cx).as_deref(), Some("Repository settings saved"));
}
