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

// ---------------------------------------------------------------------------------------------- the clone dialog's choice

mod choice {
    use std::sync::Arc;

    use super::*;
    use crate::dialogs::{FieldId, FieldKind, Form};
    use crate::header::AuthenticationChoice;
    use crate::platform::ToolDiscovery;

    struct Rig {
        choice: SettingsAuthenticationChoice,
        form: Form,
        mode: FieldId,
        key: FieldId,
    }

    impl Rig {
        fn new(probe: FakeProbe) -> Self {
            let discovery = Arc::new(ToolDiscovery::new(Arc::new(probe)));
            let mut choice = SettingsAuthenticationChoice::new(discovery);
            let mut form = Form::new();
            let ids: Vec<FieldId> = choice.fields().into_iter().map(|field| form.add(field)).collect();
            choice.attach(ids.clone());
            Self { choice, form, mode: ids[0], key: ids[1] }
        }

        /// The user picks a mode (the clone dialog tells the choice, as `FormModel::field_changed`).
        fn pick(&mut self, kind: GitAuthenticationKind) {
            self.form.select(self.mode, Some(&kind.to_number().to_string()));
            self.choice.field_changed(self.mode, &mut self.form);
        }

        fn type_into(&mut self, field: FieldId, text: &str) {
            self.form.set_text(field, text);
            self.choice.field_changed(field, &mut self.form);
        }

        fn key_visible(&self) -> bool {
            self.form.field(self.key).visible
        }

        fn problem(&self, url: &str) -> Option<String> {
            self.choice.check(url, &self.form)()
        }

        fn modes(&self) -> usize {
            match self.form.field(self.mode).kind() {
                FieldKind::Choice(choice) => choice.items().len(),
                _ => 0,
            }
        }
    }

    const REMOTE_SSH: &str = "git@git.example.com:team/project.git";
    const REMOTE_HTTPS: &str = "https://git.example.com/team/project.git";

    #[test]
    fn automatic_is_no_authentication_and_every_os_has_four_modes() {
        let windows = Rig::new(windows());
        let labels: Vec<String> = windows.choice.fields().iter().map(|field| field.label().to_string()).collect();
        assert_eq!(labels, ["Authentication", "Private key file"]);
        assert_eq!(
            windows.form.selected(windows.mode).map(|item| item.label.to_string()).as_deref(),
            Some("Automatic")
        );
        assert_eq!(windows.choice.authentication(&windows.form), None);
        assert!(!windows.key_visible());
        assert_eq!(windows.modes(), 4);
        assert_eq!(Rig::new(linux()).modes(), 4);
    }

    /// The Clone dialog does not know the Git settings for the address: its sentence is true with an empty
    /// `credential.helper` too.
    #[test]
    fn automatic_promises_no_saved_sign_in_where_the_settings_switch_them_off() {
        let mut rig = Rig::new(linux());
        let hint = |rig: &Rig| rig.form.field(rig.mode).hint.as_ref().map(ToString::to_string).unwrap_or_default();
        let said = hint(&rig);
        assert!(
            said.contains("the sign-in saved for the server, unless your Git settings switch saved sign-ins off."),
            "{said}"
        );
        rig.pick(GitAuthenticationKind::OpenSshAgent);
        assert_eq!(hint(&rig), AuthenticationMode::OPEN_SSH_AGENT.description);
        rig.pick(GitAuthenticationKind::GitDefaults);
        assert_eq!(hint(&rig), said, "chosen again");
    }

    #[test]
    fn a_mode_shows_the_fields_it_uses() {
        let mut rig = Rig::new(windows());
        rig.pick(GitAuthenticationKind::OpenSshKey);
        assert!(rig.key_visible());
        // The key is needed: the dialog cannot be accepted without it.
        assert!(!rig.form.all_valid());
        rig.type_into(rig.key, WIN_KEY);
        assert!(rig.form.all_valid());
        rig.pick(GitAuthenticationKind::OpenSshAgent);
        assert!(!rig.key_visible());
        rig.pick(GitAuthenticationKind::HttpsGcm);
        assert!(!rig.key_visible());
        rig.pick(GitAuthenticationKind::GitDefaults);
        assert!(!rig.key_visible());
        assert_eq!(rig.choice.authentication(&rig.form), None);
    }

    #[test]
    fn the_value_keeps_only_what_the_mode_uses() {
        use sgd_core::GitAuthenticationKind as Core;
        let mut rig = Rig::new(windows());
        rig.pick(GitAuthenticationKind::OpenSshKey);
        rig.type_into(rig.key, WIN_KEY);
        let key = rig.choice.authentication(&rig.form).unwrap();
        assert_eq!(
            (key.kind, key.client_path.as_deref(), key.key_path.as_deref()),
            (Core::OpenSshKey, None, Some(WIN_KEY))
        );

        rig.pick(GitAuthenticationKind::OpenSshAgent);
        let agent = rig.choice.authentication(&rig.form).unwrap();
        assert_eq!((agent.kind, agent.client_path, agent.key_path), (Core::OpenSshAgent, None, None));

        rig.pick(GitAuthenticationKind::HttpsGcm);
        let account = rig.choice.authentication(&rig.form).unwrap();
        assert_eq!((account.kind, account.client_path, account.key_path), (Core::HttpsGcm, None, None));
    }

    #[test]
    fn the_check_refuses_a_mode_that_does_not_fit_the_url_or_names_a_missing_file() {
        let mut rig = Rig::new(windows());
        assert_eq!(rig.problem(REMOTE_HTTPS), None);

        rig.pick(GitAuthenticationKind::HttpsGcm);
        assert_eq!(rig.problem(REMOTE_HTTPS), None);
        assert_eq!(rig.problem(REMOTE_SSH).as_deref(), Some("Choose an HTTPS URL to sign in with an account name."));

        rig.pick(GitAuthenticationKind::OpenSshKey);
        rig.type_into(rig.key, WIN_KEY);
        assert_eq!(rig.problem(REMOTE_SSH), None);
        assert_eq!(rig.problem(REMOTE_HTTPS).as_deref(), Some("Choose an SSH URL for this authentication method."));
        rig.type_into(rig.key, r"C:\Users\alex\.ssh\missing");
        assert_eq!(rig.problem(REMOTE_SSH).as_deref(), Some("Choose an existing private key file."));
    }
}
