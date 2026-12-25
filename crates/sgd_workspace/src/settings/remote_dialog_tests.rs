//! Tests the C# suite does not have for the pieces the settings dialogs are made of: the authentication fields, the
//! GitHub accounts dialog (over a fake Git Credential Manager) and Repository settings' remote section (over a
//! disposable repository with a private Git configuration and local paths as remotes; no network).
//!
//! Everything here is simulated or local: no sign-in, key, agent or network host is touched. Tests that need Git skip
//! themselves when it is not installed.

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
use crate::secret::Secret;
use crate::signin::CredentialsDialog;

const WIN_KEY: &str = r"C:\Users\alex\.ssh\id_ed25519";

fn fields_with(probe: FakeProbe, host: &TestHost, cx: &mut TestAppContext) -> Entity<AuthenticationFields> {
    let discovery = Arc::new(ToolDiscovery::new(Arc::new(probe)));
    let picker = host.picker.clone();
    cx.new(|_| AuthenticationFields::new(discovery, Some(picker)))
}

fn windows_probe() -> FakeProbe {
    FakeProbe::new(OsFamily::Windows).with_files([WIN_KEY]).with_pipes(["openssh-ssh-agent"])
}

/// A machine whose file check fails (panics) the next time it is asked, as a fault in the platform code would.
struct PanicOnce {
    inner: FakeProbe,
    armed: Arc<std::sync::atomic::AtomicBool>,
}

impl crate::platform::SystemProbe for PanicOnce {
    fn os(&self) -> OsFamily {
        self.inner.os()
    }
    fn file_exists(&self, path: &str) -> bool {
        if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            panic!("the probe failed");
        }
        self.inner.file_exists(path)
    }
    fn directory_exists(&self, path: &str) -> bool {
        self.inner.directory_exists(path)
    }
    fn directories(&self, path: &str, pattern: &str) -> Vec<String> {
        self.inner.directories(path, pattern)
    }
    fn environment(&self, name: &str) -> Option<String> {
        self.inner.environment(name)
    }
    fn folder(&self, folder: crate::platform::KnownFolder) -> String {
        self.inner.folder(folder)
    }
    fn named_pipes(&self) -> Vec<String> {
        self.inner.named_pipes()
    }
}

// ---------------------------------------------------------------------- authentication fields

#[gpui::test]
async fn a_path_check_that_panics_is_a_problem_never_no_problem_and_the_next_check_works(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let probe = PanicOnce { inner: windows_probe(), armed: armed.clone() };
    let picker = host.picker.clone();
    let fields = cx.new(|_| AuthenticationFields::new(Arc::new(ToolDiscovery::new(Arc::new(probe))), Some(picker)));
    fields.update(cx, |fields, cx| fields.set_mode(AuthenticationMode::OPEN_SSH_KEY, cx));
    cx.run_until_parked();

    armed.store(true, std::sync::atomic::Ordering::SeqCst);
    fields.update(cx, |fields, cx| fields.set_key_path(WIN_KEY, cx));
    cx.run_until_parked();
    let problem = fields.read_with(cx, |fields, _| fields.validation_error());
    assert!(
        problem.as_deref().is_some_and(|text| text.starts_with("An internal error stopped this read.")),
        "{problem:?}"
    );

    // The save-time check of the same fields is an error too, not "nothing to say".
    armed.store(true, std::sync::atomic::Ordering::SeqCst);
    let cancel = Cancel::new();
    let checked = fields.update(cx, |fields, cx| fields.check(&cancel, cx)).await;
    assert!(checked.is_err(), "{checked:?}");

    // The next check asks again and finds the key: the problem goes.
    let again = fields.update(cx, |fields, cx| fields.check(&cancel, cx)).await.unwrap();
    assert_eq!(again, None);
    assert_eq!(fields.read_with(cx, |fields, _| fields.validation_error()), None);
}

#[gpui::test]
async fn choosing_the_agent_needs_no_client_and_no_key(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let fields = fields_with(windows_probe(), &host, cx);
    fields.update(cx, |fields, cx| fields.set_mode(AuthenticationMode::OPEN_SSH_AGENT, cx));
    cx.run_until_parked();
    fields.read_with(cx, |fields, _| {
        assert!(!fields.show_key());
        assert!(fields.detection_ok());
        assert!(
            fields.detection_text().unwrap().contains("The Windows OpenSSH Authentication Agent service is running.")
        );
        assert_eq!(
            fields.value(),
            Some(GitAuthentication { kind: GitAuthenticationKind::OpenSshAgent, client_path: None, key_path: None })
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
        client_path: None,
        key_path: Some(r"C:\kept\id".into()),
    };
    fields.update(cx, |fields, cx| fields.set_value(Some(&saved), cx));
    cx.run_until_parked();
    fields.read_with(cx, |fields, _| {
        assert_eq!(fields.mode(), AuthenticationMode::OPEN_SSH_KEY);
        assert_eq!(fields.key_path(), r"C:\kept\id"); // nothing auto-filled over a saved value
        assert_eq!(fields.value(), Some(saved.clone()));
    });

    fields.update(cx, |fields, cx| {
        fields.set_value(None, cx);
        fields.set_mode(AuthenticationMode::HTTPS_GCM, cx);
        fields.set_url("git@github.com:a/b.git", cx);
    });
    assert_eq!(
        fields.read_with(cx, |fields, _| fields.validation_error()).as_deref(),
        Some("Choose an HTTPS URL to sign in with an account name.")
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
    // Without a file dialog the field says so, and a typed path clears it.
    host.picker.unavailable.set(true);
    fields.update(cx, |fields, cx| fields.browse_key(cx));
    cx.run_until_parked();
    assert_eq!(
        fields.read_with(cx, |fields, _| fields.key_error()).as_deref(),
        Some("File dialogs are not available.")
    );
    fields.update(cx, |fields, cx| fields.set_key_path(r"C:\typed\id", cx));
    assert_ne!(
        fields.read_with(cx, |fields, _| fields.key_error()).as_deref(),
        Some("File dialogs are not available.")
    );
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
    accounts: Mutex<Vec<String>>,
    can_save: Mutex<bool>,
    /// What `sign_in` was given: the user name and the length of the secret (never its text).
    signed_in: Mutex<Vec<(String, usize)>>,
    forgotten: Mutex<Vec<String>>,
    /// When set, `list` fails with this text.
    list_error: Mutex<Option<String>>,
}

impl FakeAccounts {
    fn new(accounts: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            accounts: Mutex::new(accounts.iter().map(ToString::to_string).collect()),
            can_save: Mutex::new(true),
            signed_in: Mutex::new(Vec::new()),
            forgotten: Mutex::new(Vec::new()),
            list_error: Mutex::new(None),
        })
    }
}

impl GitHubAccounts for FakeAccounts {
    fn list(&self, _cancel: &Cancel) -> anyhow::Result<Vec<String>> {
        if let Some(text) = self.list_error.lock().unwrap().clone() {
            anyhow::bail!(text);
        }
        Ok(self.accounts.lock().unwrap().clone())
    }

    fn can_save(&self) -> bool {
        *self.can_save.lock().unwrap()
    }

    fn sign_in(&self, username: &str, token: &Secret) -> anyhow::Result<()> {
        if !self.can_save() {
            return Err(anyhow::Error::new(GitError { message: "The store cannot be written.".into(), exit_code: 1 }));
        }
        self.signed_in.lock().unwrap().push((username.to_string(), token.len()));
        self.accounts.lock().unwrap().push(username.to_string());
        Ok(())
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
        assert!(dialog.can_sign_in() && dialog.can_forget());
        assert_eq!(dialog.dialog().title.to_string(), "GitHub accounts");
        assert!(!dialog.dialog().has_cancel());
    });
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
}

#[gpui::test]
async fn an_empty_list_is_said_only_after_it_was_read_and_a_failed_read_is_an_error_not_empty(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let fake = FakeAccounts::new(&[]);
    let settings_host = host.host.clone();
    let backend: Arc<dyn GitHubAccounts> = fake.clone();
    let dialog = cx.new(|cx| GitHubAccountsDialog::new(settings_host, Some(backend), cx));
    // Still being read: neither "no accounts" nor a list.
    dialog.read_with(cx, |dialog, _| {
        assert!(!dialog.is_empty(), "an unread list is not an empty one");
        assert!(dialog.status().starts_with("Reading"));
    });
    cx.run_until_parked();
    dialog.read_with(cx, |dialog, _| {
        assert!(dialog.is_empty());
        assert_eq!(dialog.status(), "No GitHub accounts saved");
    });
    // A read that fails is shown as the error and never as "No GitHub accounts saved".
    let broken = FakeAccounts::new(&[]);
    *broken.list_error.lock().unwrap() = Some("The credential store could not be read.".into());
    let (dialog, _shown) = open_accounts(&host, &broken, cx);
    dialog.read_with(cx, |dialog, _| {
        assert!(!dialog.is_empty());
        assert!(dialog.status_is_error());
        assert_eq!(dialog.status(), "The credential store could not be read.");
    });
}

#[gpui::test]
async fn a_store_that_cannot_be_written_says_why_and_offers_no_sign_in(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let fake = FakeAccounts::new(&["alex"]);
    *fake.can_save.lock().unwrap() = false;
    let (dialog, shown) = open_accounts(&host, &fake, cx);
    dialog.read_with(cx, |dialog, _| {
        assert!(dialog.is_available());
        assert!(!dialog.can_sign_in());
        assert!(dialog.sign_in_tooltip().ends_with("Your sign-in is kept until the app closes."));
        assert!(dialog.can_forget());
    });
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
}

#[gpui::test]
async fn signing_in_asks_in_the_sign_in_dialog_and_ends_with_a_notice_and_a_fresh_list(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let fake = FakeAccounts::new(&["alex"]);
    let (dialog, shown) = open_accounts(&host, &fake, cx);
    let signing_in = cx.update(|cx| GitHubAccountsDialog::sign_in(&dialog, cx));
    cx.run_until_parked();
    let credentials = current_is::<CredentialsDialog>(&host, cx).expect("the sign-in dialog is shown over this one");
    credentials.update(cx, |credentials, _| {
        assert!(credentials.is_github() && credentials.can_save());
        credentials.set_username("alex-new");
        credentials.set_secret(Secret::from_text("ghp_not_a_real_token"));
    });
    cx.update(|cx| credentials.accept(cx));
    signing_in.await;
    cx.run_until_parked();
    assert_eq!(host.notice(cx).as_deref(), Some("Signed in to GitHub"));
    dialog.read_with(cx, |dialog, _| {
        assert_eq!(dialog.accounts(), ["alex", "alex-new"]);
        assert!(!dialog.is_working());
    });
    assert_eq!(*fake.signed_in.lock().unwrap(), [("alex-new".to_string(), "ghp_not_a_real_token".len())]);
    assert!(!host.host.operations.read_with(cx, |tracker, _| tracker.is_busy()));

    // Cancel in the sign-in dialog signs nothing in and shows no error.
    let signing_in = cx.update(|cx| GitHubAccountsDialog::sign_in(&dialog, cx));
    cx.run_until_parked();
    let credentials = current_is::<CredentialsDialog>(&host, cx).expect("the sign-in dialog is shown again");
    cx.update(|cx| credentials.cancel(cx));
    signing_in.await;
    cx.run_until_parked();
    assert_eq!(fake.signed_in.lock().unwrap().len(), 1);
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

/// A password in a remote's address is not shown, and saving without touching the field leaves the address as it was.
#[gpui::test]
async fn a_password_in_the_address_is_not_shown_and_stays_where_it_is(cx: &mut TestAppContext) {
    for (stored, shown_as, said) in [
        ("ssh://ann:not-a-real-password@example.invalid/r.git", "ssh://example.invalid/r.git", true),
        ("file://ann:not-a-real-password@example.invalid/r.git", "file://example.invalid/r.git", true),
        ("x::https://ann:not-a-real-password@example.invalid/r.git", "x::https://example.invalid/r.git", true),
        ("ann:not-a-real-password@example.invalid:r.git", "example.invalid:r.git", true),
        // (the engine leaves the sign-in of an http address out by itself)
        ("https://ann:not-a-real-password@example.invalid/r.git", "https://example.invalid/r.git", false),
    ] {
        let host = TestHost::new(cx);
        let Some(((dialog, shown), directory)) = open_repository(&host, "orchard", cx) else { return };
        cx.update(|cx| dialog.cancel(cx));
        assert!(!shown.await);
        host.git_cli(&directory, &["remote", "add", "origin", stored]);
        let (dialog, shown) = show_repository(&host, &directory, cx);
        dialog.read_with(cx, |dialog, cx| {
            assert_eq!(dialog.url(), shown_as);
            assert_eq!(dialog.url_hides_a_sign_in(), said, "{stored}");
            assert!(!dialog.has_unsaved_remote_changes(cx), "{stored}");
        });
        // other settings are changed and saved: the repository's configuration stays byte for byte
        let config = directory.join(".git").join("config");
        let before = std::fs::read(&config).unwrap();
        let refresh = dialog.read_with(cx, |dialog, _| dialog.refresh_from_changes());
        dialog.update(cx, |dialog, cx| {
            dialog.set_alias("Another name", cx);
            dialog.set_refresh_from_changes(!refresh, cx);
        });
        cx.update(|cx| dialog.accept(cx));
        assert!(shown.await, "{stored}");
        assert_eq!(std::fs::read(&config).unwrap(), before, "{stored}");
        assert_eq!(host.git_cli(&directory, &["config", "remote.origin.url"]), stored);
    }
}

/// The built-in engine works with names as text: a remote with another name is not in the list, and the dialog says so.
#[gpui::test]
async fn a_remote_whose_name_is_not_text_is_named_beside_the_list(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let Some((_, _, directory)) = host.open_checkout("orchard") else { return };
    host.git_cli(&directory, &["remote", "add", "origin", "https://github.com/example/orchard.git"]);
    let file = directory.join(".git").join("config");
    let mut settings = std::fs::read(&file).unwrap();
    settings.extend_from_slice(b"[remote \"r\xe9mote\"]\n\turl = https://github.com/example/other.git\n");
    std::fs::write(&file, settings).unwrap();
    // (no variables of its own: libgit2 takes the first configuration of the process for every test in it)
    let native = sgd_core::Git::native(Vec::new());
    let location = native.open(&directory).unwrap();
    if let Some(checkout) = host.shell.checkout.borrow_mut().as_mut() {
        checkout.git = native;
        checkout.location = location;
    }
    let (dialog, shown) = show_repository(&host, &directory, cx);
    dialog.read_with(cx, |dialog, _| {
        let names: Vec<_> = dialog.remotes().iter().map(|remote| remote.caption().to_string()).collect();
        assert_eq!(names, ["origin", "New remote…"], "{:?}", dialog.status());
        let note = dialog.remotes_note().expect("a note");
        assert!(note.contains("r\u{fffd}mote") && note.contains("not UTF-8"), "{note}");
    });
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

/// A repository the built-in engine only reads: its remotes are shown and the alias is saved, but the fields of the remote
/// are disabled, and a new remote is refused before anything is typed.
#[gpui::test]
async fn the_remotes_of_a_sha256_repository_are_only_read(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    let Some((_, _, plain)) = host.open_checkout("plain") else { return };
    let directory = host.root.join("sha256");
    std::fs::create_dir_all(&directory).unwrap();
    host.git_cli(&plain, &["init", "--quiet", "--object-format=sha256", &directory.to_string_lossy()]);
    host.git_cli(&directory, &["remote", "add", "origin", "https://example.com/orchard.git"]);
    host.git_cli(&directory, &["config", "core.untrackedCache", "true"]);
    for (folder, only_read) in [(&plain, false), (&directory, true)] {
        let git = sgd_core::Git::native(Vec::new());
        let location = git.open(folder).unwrap();
        let path = folder.to_string_lossy().into_owned();
        *host.shell.checkout.borrow_mut() =
            Some(super::OpenCheckout { git, location, main_path: path.clone(), checkout_path: path });
        let config = std::fs::read(folder.join(".git").join("config")).unwrap();
        let (dialog, shown) = show_repository(&host, folder, cx);
        let new = dialog.read_with(cx, |dialog, _| {
            assert!(dialog.is_ready());
            assert_eq!(dialog.can_edit_remote(), !only_read);
            assert_eq!(dialog.can_turn_off_git_speed_ups(), !only_read);
            dialog.remotes().iter().position(|remote| remote.is_new).unwrap()
        });
        dialog.update(cx, |dialog, cx| dialog.set_alias("Known as", cx));
        assert!(dialog.read_with(cx, |dialog, cx| dialog.can_accept(cx)));
        dialog.update(cx, |dialog, cx| dialog.select_remote(new, cx));
        cx.run_until_parked();
        dialog.read_with(cx, |dialog, cx| {
            assert_eq!(dialog.remote_error(cx).as_deref() == Some(sgd_core::NOT_YET_WITH_SHA256), only_read);
            assert_eq!(dialog.can_accept(cx), !only_read);
        });
        cx.update(|cx| dialog.cancel(cx));
        assert!(!shown.await);
        assert_eq!(config, std::fs::read(folder.join(".git").join("config")).unwrap());
    }
}
