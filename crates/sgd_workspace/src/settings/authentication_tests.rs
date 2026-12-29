//! Port of `AuthenticationTests` (tests/SimpleGit.Workspace.Tests/AuthenticationTests.cs), for the four modes of the
//! built-in engine (Automatic, an HTTPS account, a private key file, an SSH agent): what each mode needs, validation
//! against the URL, saved modes and the repository data kept with a registration. Everything here is simulated: no
//! process starts and no network or key is touched (a fake probe stands in for the machine). The engine runs no SSH
//! client program, so there is no client path, Plink mode or `GIT_SSH_COMMAND` to test.
//!
//! Not ported: `No_secret_reaches_settings`' reflection over `GitAuthentication`'s properties (Rust has no
//! reflection; the stored struct's three fields are asserted through the serialized JSON instead).

use super::*;
use crate::platform::OsFamily;
use crate::platform::fake_probe::FakeProbe;

const WIN_KEY: &str = r"C:\Users\alex\.ssh\id_ed25519";

fn windows() -> FakeProbe {
    FakeProbe::new(OsFamily::Windows).with_files([WIN_KEY])
}

fn linux() -> FakeProbe {
    FakeProbe::new(OsFamily::Linux).with_files(["/home/alex/.ssh/id_ed25519"])
}

fn auth(kind: GitAuthenticationKind, client: Option<&str>, key: Option<&str>) -> GitAuthentication {
    GitAuthentication { kind, client_path: client.map(String::from), key_path: key.map(String::from) }
}

fn plain(kind: GitAuthenticationKind) -> GitAuthentication {
    auth(kind, None, None)
}

#[test]
fn the_same_four_modes_are_offered_on_every_os() {
    for os in [OsFamily::Windows, OsFamily::MacOs, OsFamily::Linux] {
        let names: Vec<_> = AuthenticationMode::for_os(os).iter().map(|mode| mode.name).collect();
        assert_eq!(
            names,
            [
                "Automatic",
                "HTTPS \u{b7} account name",
                "SSH \u{b7} private key file",
                "SSH \u{b7} agent (OpenSSH or Pageant)"
            ],
            "{os:?}"
        );
    }
    // Pageant is the agent mode; a number this version does not know reads as Automatic.
    assert_eq!(AuthenticationMode::of(GitAuthenticationKind::Pageant), AuthenticationMode::OPEN_SSH_AGENT);
    assert_eq!(AuthenticationMode::of(GitAuthenticationKind::Unknown(9)), AuthenticationMode::GIT_DEFAULTS);
}

#[test]
fn only_the_asking_modes_may_prompt() {
    assert!(AuthenticationRules::may_prompt(Some(&plain(GitAuthenticationKind::HttpsGcm)), None));
    assert!(AuthenticationRules::may_prompt(Some(&plain(GitAuthenticationKind::OpenSshAgent)), None));
    assert!(AuthenticationRules::may_prompt(None, Some("https://github.com/a/b.git")));
    assert!(AuthenticationRules::may_prompt(None, Some("git@github.com:a/b.git")));
    assert!(!AuthenticationRules::may_prompt(None, Some("/srv/a.git")));
}

#[test]
fn validation_matches_the_mode_and_the_url() {
    let probe = windows();
    assert_eq!(AuthenticationRules::problem(None, "anything", &probe), None);
    assert_eq!(
        AuthenticationRules::problem(Some(&plain(GitAuthenticationKind::HttpsGcm)), "git@github.com:a/b.git", &probe)
            .as_deref(),
        Some("Choose an HTTPS URL to sign in with an account name.")
    );
    assert_eq!(
        AuthenticationRules::problem(
            Some(&plain(GitAuthenticationKind::HttpsGcm)),
            "https://github.com/a/b.git",
            &probe
        ),
        None
    );
    assert_eq!(
        AuthenticationRules::problem(
            Some(&plain(GitAuthenticationKind::OpenSshAgent)),
            "https://github.com/a/b.git",
            &probe
        )
        .as_deref(),
        Some("Choose an SSH URL for this authentication method.")
    );
    assert_eq!(
        AuthenticationRules::problem(
            Some(&plain(GitAuthenticationKind::OpenSshAgent)),
            "git@github.com:a/b.git",
            &probe
        ),
        None
    );
    assert_eq!(
        AuthenticationRules::problem(
            Some(&auth(GitAuthenticationKind::OpenSshKey, None, Some(r"C:\nope"))),
            "ssh://git@h/a.git",
            &probe
        )
        .as_deref(),
        Some("Choose an existing private key file.")
    );
    assert_eq!(
        AuthenticationRules::problem(
            Some(&auth(GitAuthenticationKind::OpenSshKey, None, Some(WIN_KEY))),
            "ssh://git@h/a.git",
            &probe
        ),
        None
    );
    let linux = linux();
    assert_eq!(
        AuthenticationRules::problem(
            Some(&auth(GitAuthenticationKind::OpenSshKey, None, Some("/home/alex/.ssh/id_ed25519"))),
            "git@host:a.git",
            &linux
        ),
        None
    );
    // A relative key path is not a key file.
    assert_eq!(
        AuthenticationRules::problem(
            Some(&auth(GitAuthenticationKind::OpenSshKey, None, Some("id_ed25519"))),
            "git@host:a.git",
            &linux
        )
        .as_deref(),
        Some("Choose an existing private key file.")
    );
}

#[test]
fn ssh_urls() {
    for (url, ssh) in [
        ("git@github.com:owner/repo.git", true),
        ("ssh://git@github.com/owner/repo.git", true),
        ("github.com:owner/repo.git", true),
        ("https://github.com/owner/repo.git", false),
        (r"C:\repos\a.git", false),
        ("/srv/a.git", false),
        ("a b:c", false),
    ] {
        assert_eq!(RemoteUrls::is_ssh(url), ssh, "{url}");
    }
}

// ---------------------------------------------------------------------- persistence

fn common_in_temp(name: &str) -> String {
    std::env::temp_dir().join(name).join(".git").to_string_lossy().into_owned()
}

#[test]
fn saved_modes_keep_only_what_the_mode_uses() {
    let mut settings = AppSettings::default();
    let common = common_in_temp("orchard");
    RemoteAuthenticationStore::set(
        &mut settings,
        &common,
        "origin",
        Some(&auth(GitAuthenticationKind::OpenSshKey, Some("stale client"), Some(WIN_KEY))),
    );
    RemoteAuthenticationStore::set(
        &mut settings,
        &common,
        "mirror",
        Some(&auth(GitAuthenticationKind::HttpsGcm, Some("stale"), Some("stale"))),
    );
    RemoteAuthenticationStore::set(
        &mut settings,
        &format!("{common}{}", std::path::MAIN_SEPARATOR),
        "origin",
        Some(&auth(GitAuthenticationKind::OpenSshAgent, Some("stale client"), Some("stale key"))),
    );

    assert_eq!(settings.remote_authentications.len(), 2); // replaced, not appended
    assert_eq!(
        RemoteAuthenticationStore::get(&settings, &common, "origin"),
        Some(plain(GitAuthenticationKind::OpenSshAgent))
    );
    assert_eq!(
        RemoteAuthenticationStore::get(&settings, &common, "mirror"),
        Some(plain(GitAuthenticationKind::HttpsGcm))
    );
    // A key keeps its path and loses a client an older version saved; Pageant is the agent mode now.
    RemoteAuthenticationStore::set(
        &mut settings,
        &common,
        "key",
        Some(&auth(GitAuthenticationKind::OpenSshKey, Some("stale client"), Some(WIN_KEY))),
    );
    assert_eq!(
        RemoteAuthenticationStore::get(&settings, &common, "key"),
        Some(auth(GitAuthenticationKind::OpenSshKey, None, Some(WIN_KEY)))
    );
    RemoteAuthenticationStore::set(
        &mut settings,
        &common,
        "putty",
        Some(&auth(GitAuthenticationKind::Pageant, Some(r"C:\PuTTY\plink.exe"), None)),
    );
    assert_eq!(
        RemoteAuthenticationStore::get(&settings, &common, "putty"),
        Some(plain(GitAuthenticationKind::OpenSshAgent))
    );
    RemoteAuthenticationStore::set(&mut settings, &common, "putty", None);
    let names: Vec<_> = RemoteAuthenticationStore::for_repository(&settings, &common).into_keys().collect();
    assert_eq!(names, ["key", "mirror", "origin"]);

    // Automatic is stored as nothing; the last matching entry wins when R32 left duplicates.
    RemoteAuthenticationStore::set(&mut settings, &common, "mirror", Some(&plain(GitAuthenticationKind::GitDefaults)));
    assert_eq!(RemoteAuthenticationStore::get(&settings, &common, "mirror"), None);
    settings.remote_authentications.push(crate::settings::app_settings::SavedRemoteAuthentication {
        common_directory: common.clone(),
        remote: "origin".into(),
        authentication: plain(GitAuthenticationKind::HttpsGcm),
    });
    assert_eq!(
        RemoteAuthenticationStore::get(&settings, &common, "origin").unwrap().kind,
        GitAuthenticationKind::HttpsGcm
    );

    RemoteAuthenticationStore::forget(&mut settings, &common);
    assert!(settings.remote_authentications.is_empty());
}

#[test]
fn no_secret_reaches_settings() {
    // The model has no field a secret could go into: only the mode and two local paths.
    let mut settings = AppSettings::default();
    RemoteAuthenticationStore::set(
        &mut settings,
        "/r/.git",
        "origin",
        Some(&auth(GitAuthenticationKind::OpenSshKey, Some("/usr/bin/ssh"), Some("/k/id"))),
    );
    RemoteAuthenticationStore::set(&mut settings, "/r/.git", "gh", Some(&plain(GitAuthenticationKind::HttpsGcm)));
    let json = settings.serialize();
    for word in ["password", "token", "passphrase", "pin", "secret"] {
        assert!(!json.to_lowercase().contains(&format!("\"{word}")), "{word}");
    }
    let document: serde_json::Value = serde_json::from_str(&json).unwrap();
    let mut names: Vec<String> = document["RemoteAuthentications"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|item| item["Authentication"].as_object().unwrap().keys().cloned().collect::<Vec<_>>())
        .collect();
    names.sort();
    names.dedup();
    assert_eq!(names, ["ClientPath", "KeyPath", "Kind"]);
}

#[test]
fn repository_data_is_forgotten_with_the_registration() {
    let mut settings = AppSettings::default();
    let common = common_in_temp("orchard");
    let other = common_in_temp("other");
    CommitIdentities::set_choice(
        &mut settings,
        &common,
        RepositoryIdentityChoice::profile(GitIdentity::new("A", "a@x")),
    );
    CommitIdentities::set_choice(&mut settings, &other, RepositoryIdentityChoice::AppDefault);
    for directory in [&common, &other] {
        RemoteAuthenticationStore::set(
            &mut settings,
            directory,
            "origin",
            Some(&plain(GitAuthenticationKind::HttpsGcm)),
        );
    }
    // Windows compares paths without case.
    let upper = if cfg!(windows) { common.to_uppercase() } else { common.clone() };
    RepositoryPreferences::forget_in(&mut settings, &upper);
    assert_eq!(CommitIdentities::choice_for(&settings, &common), RepositoryIdentityChoice::Automatic);
    assert_eq!(RemoteAuthenticationStore::get(&settings, &common, "origin"), None);
    assert_eq!(CommitIdentities::choice_for(&settings, &other), RepositoryIdentityChoice::AppDefault);
    assert!(RemoteAuthenticationStore::get(&settings, &other, "origin").is_some());
}

// ---------------------------------------------------------------------------------------------- the clone dialog

mod clone {
    use std::sync::Arc;

    use gpui::{AppContext as _, Entity, TestAppContext};

    use super::*;
    use crate::dialogs::form::edit;
    use crate::dialogs::{DialogModel as _, FormModel as _};
    use crate::header::CloneDialog;
    use crate::platform::ToolDiscovery;

    const REMOTE_SSH: &str = "git@git.example.com:team/project.git";
    const REMOTE_HTTPS: &str = "https://git.example.com/team/project.git";

    struct Rig {
        fields: Entity<AuthenticationFields>,
        dialog: Entity<CloneDialog>,
    }

    impl Rig {
        fn new(probe: FakeProbe, url: &str, cx: &mut TestAppContext) -> Self {
            let discovery = Arc::new(ToolDiscovery::new(Arc::new(probe)));
            let fields = cx.new(|_| AuthenticationFields::new(discovery, None).for_clone());
            let shared = fields.clone();
            let dialog = cx.new(|cx| CloneDialog::new(None, Some(shared), false, OsFamily::Windows, cx));
            let rig = Self { fields, dialog };
            rig.dialog.update(cx, |dialog, cx| {
                let destination = dialog.destination;
                edit(dialog, cx, |form| form.set_text(destination, "orchard"));
            });
            rig.type_url(url, cx);
            rig
        }

        fn type_url(&self, url: &str, cx: &mut TestAppContext) {
            self.dialog.update(cx, |dialog, cx| {
                let field = dialog.url;
                edit(dialog, cx, |form| form.set_text(field, url));
            });
            cx.run_until_parked();
        }

        fn pick(&self, mode: AuthenticationMode, cx: &mut TestAppContext) {
            self.fields.update(cx, |fields, cx| fields.set_mode(mode, cx));
            cx.run_until_parked();
        }

        fn type_key(&self, key: &str, cx: &mut TestAppContext) {
            self.fields.update(cx, |fields, cx| fields.set_key_path(key, cx));
            cx.run_until_parked();
        }

        /// Whether Clone can be pressed, and what is said when it cannot.
        fn state(&self, cx: &mut TestAppContext) -> (bool, Option<String>) {
            let can = self.dialog.read_with(cx, |dialog, cx| dialog.can_accept(cx));
            let said = self.fields.read_with(cx, |fields, _| fields.key_error().or_else(|| fields.shown_problem()));
            (can, said)
        }

        fn chosen(&self, cx: &mut TestAppContext) -> Option<sgd_core::GitAuthentication> {
            self.dialog.read_with(cx, |dialog, cx| dialog.authentication(cx))
        }
    }

    /// The Clone dialog does not know the Git settings for the address: its sentence is true with an empty
    /// `credential.helper` too. And it has no field for the account.
    #[gpui::test]
    fn two_sentences_under_the_mode_are_its_own(cx: &mut TestAppContext) {
        let rig = Rig::new(linux(), REMOTE_HTTPS, cx);
        let said = |rig: &Rig, cx: &mut TestAppContext| rig.fields.read_with(cx, |fields, _| fields.mode_description());
        let automatic = said(&rig, cx);
        assert!(
            automatic.contains("the sign-in saved for the server, unless your Git settings switch saved sign-ins off."),
            "{automatic}"
        );
        assert_eq!(rig.chosen(cx), None);
        rig.pick(AuthenticationMode::HTTPS_GCM, cx);
        assert!(said(&rig, cx).starts_with("Put the account name in the address"));
        for mode in [AuthenticationMode::OPEN_SSH_AGENT, AuthenticationMode::OPEN_SSH_KEY] {
            rig.pick(mode, cx);
            assert_eq!(said(&rig, cx), mode.description);
        }
        rig.pick(AuthenticationMode::GIT_DEFAULTS, cx);
        assert_eq!(said(&rig, cx), automatic, "chosen again");
    }

    #[gpui::test]
    fn the_clone_gets_only_what_the_mode_uses(cx: &mut TestAppContext) {
        use sgd_core::GitAuthenticationKind as Core;
        let rig = Rig::new(windows(), REMOTE_SSH, cx);
        rig.pick(AuthenticationMode::OPEN_SSH_KEY, cx);
        rig.type_key(WIN_KEY, cx);
        let key = rig.chosen(cx).unwrap();
        assert_eq!(
            (key.kind, key.client_path.as_deref(), key.key_path.as_deref()),
            (Core::OpenSshKey, None, Some(WIN_KEY))
        );
        rig.pick(AuthenticationMode::OPEN_SSH_AGENT, cx);
        let agent = rig.chosen(cx).unwrap();
        assert_eq!((agent.kind, agent.client_path, agent.key_path), (Core::OpenSshAgent, None, None));
        rig.pick(AuthenticationMode::HTTPS_GCM, cx);
        let account = rig.chosen(cx).unwrap();
        assert_eq!((account.kind, account.client_path, account.key_path), (Core::HttpsGcm, None, None));
    }

    #[gpui::test]
    fn clone_waits_for_a_mode_that_fits_the_address_and_a_key_that_is_there(cx: &mut TestAppContext) {
        let rig = Rig::new(windows(), REMOTE_HTTPS, cx);
        let no = |text: &str| (false, Some(text.to_string()));
        assert_eq!(rig.state(cx), (true, None));

        rig.pick(AuthenticationMode::HTTPS_GCM, cx);
        assert_eq!(rig.state(cx), (true, None));
        rig.type_url(REMOTE_SSH, cx);
        assert_eq!(rig.state(cx), no("Choose an HTTPS URL to sign in with an account name."));

        rig.pick(AuthenticationMode::OPEN_SSH_KEY, cx);
        assert_eq!(rig.state(cx), no("Choose the private key file."));
        rig.type_key(WIN_KEY, cx);
        assert_eq!(rig.state(cx), (true, None));
        rig.type_url(REMOTE_HTTPS, cx);
        assert_eq!(rig.state(cx), no("Choose an SSH URL for this authentication method."));
        rig.type_url(REMOTE_SSH, cx);
        rig.type_key(r"C:\Users\alex\.ssh\missing", cx);
        assert_eq!(rig.state(cx), no("Choose an existing private key file."));
        // No address yet: only the address is missing.
        rig.pick(AuthenticationMode::OPEN_SSH_AGENT, cx);
        rig.type_url("", cx);
        assert_eq!(rig.state(cx), (false, None));
    }

    /// The error of a clone that failed goes when another way to sign in is chosen, as with the dialog's other fields.
    #[gpui::test]
    fn another_mode_takes_the_error_of_the_last_try_away(cx: &mut TestAppContext) {
        let rig = Rig::new(windows(), REMOTE_HTTPS, cx);
        rig.dialog.update(cx, |dialog, _| dialog.dialog_mut().error = Some("The server refused the sign-in.".into()));
        rig.pick(AuthenticationMode::HTTPS_GCM, cx);
        assert_eq!(rig.dialog.read_with(cx, |dialog, _| dialog.dialog().error.clone()), None);
        assert_eq!(rig.dialog.read_with(cx, |dialog, _| dialog.form().fields().count()), 4);
    }
}
