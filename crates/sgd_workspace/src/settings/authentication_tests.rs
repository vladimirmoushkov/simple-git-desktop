//! Port of `AuthenticationTests` (tests/SimpleGit.Workspace.Tests/AuthenticationTests.cs): the modes per OS, what
//! each mode hands to Git, validation against the URL, saved modes and the repository data kept with a registration.
//! Everything here is simulated: no process starts and no network or key is touched (a fake probe stands in for the
//! machine); the real-Git route checks are in `sgd_core`'s tests.
//!
//! Not ported: `No_secret_reaches_settings`' reflection over `GitAuthentication`'s properties (Rust has no
//! reflection; the stored struct's three fields are asserted through the serialized JSON instead).

use super::*;
use crate::platform::OsFamily;
use crate::platform::fake_probe::FakeProbe;

const WIN_SSH: &str = r"C:\Windows\System32\OpenSSH\ssh.exe";
const WIN_KEY: &str = r"C:\Users\alex\.ssh\id_ed25519";
const PLINK: &str = r"C:\Program Files\PuTTY\plink.exe";

fn windows() -> FakeProbe {
    FakeProbe::new(OsFamily::Windows).with_files([WIN_SSH, WIN_KEY, PLINK])
}

fn linux() -> FakeProbe {
    FakeProbe::new(OsFamily::Linux).with_files(["/usr/bin/ssh", "/home/alex/.ssh/id_ed25519"])
}

fn auth(kind: GitAuthenticationKind, client: Option<&str>, key: Option<&str>) -> GitAuthentication {
    GitAuthentication { kind, client_path: client.map(String::from), key_path: key.map(String::from) }
}

fn plain(kind: GitAuthenticationKind) -> GitAuthentication {
    auth(kind, None, None)
}

#[test]
fn modes_are_offered_per_os_with_pageant_on_windows_only() {
    assert_eq!(AuthenticationMode::for_os(OsFamily::Windows).len(), 5);
    assert!(!AuthenticationMode::for_os(OsFamily::MacOs).contains(&AuthenticationMode::PAGEANT));
    assert!(!AuthenticationMode::for_os(OsFamily::Linux).contains(&AuthenticationMode::PAGEANT));
    let names: Vec<_> = AuthenticationMode::for_os(OsFamily::Windows).iter().map(|mode| mode.name).collect();
    assert_eq!(
        names,
        [
            "Git defaults",
            "HTTPS · Git Credential Manager",
            "OpenSSH · private key file",
            "OpenSSH · agent or security key",
            "Plink · Pageant or YubiKey"
        ]
    );
}

#[test]
fn each_mode_maps_to_git_arguments_and_environment() {
    assert_eq!(AuthenticationRules::setup(None, OsFamily::Windows).unwrap(), TransportSetup::none());
    assert_eq!(
        AuthenticationRules::setup(Some(&plain(GitAuthenticationKind::GitDefaults)), OsFamily::Linux).unwrap(),
        TransportSetup::none()
    );

    let gcm = AuthenticationRules::setup(Some(&plain(GitAuthenticationKind::HttpsGcm)), OsFamily::MacOs).unwrap();
    assert_eq!(gcm.config_arguments, ["-c", "credential.helper=", "-c", "credential.helper=manager"]);
    assert!(gcm.environment.is_empty());

    let key = AuthenticationRules::setup(
        Some(&auth(GitAuthenticationKind::OpenSshKey, Some(WIN_SSH), Some(WIN_KEY))),
        OsFamily::Windows,
    )
    .unwrap();
    assert_eq!(
        key.environment["GIT_SSH_COMMAND"],
        "'C:/Windows/System32/OpenSSH/ssh.exe' -o IdentitiesOnly=yes -i 'C:/Users/alex/.ssh/id_ed25519'"
    );
    assert_eq!(key.environment["GIT_SSH_VARIANT"], "ssh");

    let agent = AuthenticationRules::setup(
        Some(&auth(GitAuthenticationKind::OpenSshAgent, Some("/usr/bin/ssh"), None)),
        OsFamily::Linux,
    )
    .unwrap();
    assert_eq!(agent.environment["GIT_SSH_COMMAND"], "'/usr/bin/ssh'");
    assert!(!agent.environment.contains_key("SSH_AUTH_SOCK")); // inherited, never replaced

    let pageant =
        AuthenticationRules::setup(Some(&auth(GitAuthenticationKind::Pageant, Some(PLINK), None)), OsFamily::Windows)
            .unwrap();
    assert_eq!(pageant.environment["GIT_SSH_COMMAND"], "'C:/Program Files/PuTTY/plink.exe' -agent -batch");
    assert_eq!(pageant.environment["GIT_SSH_VARIANT"], "plink");
    assert!(
        AuthenticationRules::setup(
            Some(&auth(GitAuthenticationKind::Pageant, Some("/usr/bin/plink"), None)),
            OsFamily::Linux
        )
        .is_err()
    );
}

#[test]
fn host_key_verification_is_never_turned_off() {
    for os in [OsFamily::Windows, OsFamily::MacOs, OsFamily::Linux] {
        for kind in
            [GitAuthenticationKind::OpenSshKey, GitAuthenticationKind::OpenSshAgent, GitAuthenticationKind::Pageant]
        {
            if kind == GitAuthenticationKind::Pageant && os != OsFamily::Windows {
                continue;
            }
            let setup = AuthenticationRules::setup(Some(&auth(kind, Some("/c/ssh"), Some("/k/id"))), os).unwrap();
            let text = setup
                .config_arguments
                .iter()
                .chain(setup.environment.values())
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            assert!(!text.contains("stricthostkeychecking"), "{os:?} {kind:?}");
            assert!(!text.contains("userknownhostsfile"), "{os:?} {kind:?}");
            assert!(!text.contains("-hostkey"), "{os:?} {kind:?}");
        }
    }
}

#[test]
fn paths_with_quotes_are_shell_safe() {
    assert_eq!(AuthenticationRules::quote("/home/o'neil/ssh", OsFamily::Linux), r#"'/home/o'"'"'neil/ssh'"#);
    assert_eq!(
        AuthenticationRules::quote(r"C:\Users\o'neil\ssh.exe", OsFamily::Windows),
        r#"'C:/Users/o'"'"'neil/ssh.exe'"#
    );
    assert_eq!(AuthenticationRules::quote(r"/a\b", OsFamily::MacOs), r"'/a\b'"); // backslashes kept outside Windows
}

#[test]
fn validation_matches_core_and_the_url() {
    let probe = windows();
    assert_eq!(AuthenticationRules::problem(None, "anything", &probe), None);
    assert_eq!(
        AuthenticationRules::problem(Some(&plain(GitAuthenticationKind::HttpsGcm)), "git@github.com:a/b.git", &probe)
            .as_deref(),
        Some("Choose an HTTPS URL for Git Credential Manager.")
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
            Some(&auth(GitAuthenticationKind::OpenSshAgent, Some(WIN_SSH), None)),
            "https://github.com/a/b.git",
            &probe
        )
        .as_deref(),
        Some("Choose an SSH URL for this authentication method.")
    );
    assert_eq!(
        AuthenticationRules::problem(
            Some(&auth(GitAuthenticationKind::OpenSshAgent, Some(r"C:\nope\ssh.exe"), None)),
            "git@github.com:a/b.git",
            &probe
        )
        .as_deref(),
        Some("Choose an installed SSH client executable.")
    );
    assert_eq!(
        AuthenticationRules::problem(
            Some(&auth(GitAuthenticationKind::OpenSshKey, Some(WIN_SSH), Some(r"C:\nope"))),
            "ssh://git@h/a.git",
            &probe
        )
        .as_deref(),
        Some("Choose an existing private key file.")
    );
    assert_eq!(
        AuthenticationRules::problem(
            Some(&auth(GitAuthenticationKind::OpenSshKey, Some(WIN_SSH), Some(WIN_KEY))),
            "ssh://git@h/a.git",
            &probe
        ),
        None
    );

    // Outside Windows a client needs no .exe (Core requires one; this layer does not).
    let linux = linux();
    assert_eq!(
        AuthenticationRules::problem(
            Some(&auth(GitAuthenticationKind::OpenSshKey, Some("/usr/bin/ssh"), Some("/home/alex/.ssh/id_ed25519"))),
            "git@host:a.git",
            &linux
        ),
        None
    );
    assert_eq!(
        AuthenticationRules::problem(
            Some(&auth(GitAuthenticationKind::Pageant, Some("/usr/bin/ssh"), None)),
            "git@host:a.git",
            &linux
        )
        .as_deref(),
        Some("PuTTY Pageant is available on Windows only.")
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

#[test]
fn core_runs_every_mode_itself_except_pageant_outside_windows() {
    let supports =
        |authentication: GitAuthentication, os| AuthenticationRules::core_supports(Some(&authentication), os);
    assert!(supports(auth(GitAuthenticationKind::Pageant, Some(PLINK), None), OsFamily::Windows));
    assert!(supports(plain(GitAuthenticationKind::HttpsGcm), OsFamily::Linux));
    assert!(supports(auth(GitAuthenticationKind::OpenSshKey, Some("/usr/bin/ssh"), Some("/k")), OsFamily::Linux));
    assert!(supports(auth(GitAuthenticationKind::OpenSshAgent, Some("/usr/bin/ssh"), None), OsFamily::MacOs));
    assert!(!supports(auth(GitAuthenticationKind::Pageant, Some("/usr/bin/plink"), None), OsFamily::Linux));
}

// ---------------------------------------------------------------------- persistence

fn common_in_temp(name: &str) -> String {
    std::env::temp_dir().join(name).join(".git").to_string_lossy().into_owned()
}

#[test]
fn saved_modes_follow_r32_rules() {
    let mut settings = AppSettings::default();
    let common = common_in_temp("orchard");
    RemoteAuthenticationStore::set(
        &mut settings,
        &common,
        "origin",
        Some(&auth(GitAuthenticationKind::OpenSshKey, Some(WIN_SSH), Some(WIN_KEY))),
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
        Some(&auth(GitAuthenticationKind::OpenSshAgent, Some(WIN_SSH), Some("stale key"))),
    );

    assert_eq!(settings.remote_authentications.len(), 2); // replaced, not appended
    assert_eq!(
        RemoteAuthenticationStore::get(&settings, &common, "origin"),
        Some(auth(GitAuthenticationKind::OpenSshAgent, Some(WIN_SSH), None))
    );
    assert_eq!(
        RemoteAuthenticationStore::get(&settings, &common, "mirror"),
        Some(plain(GitAuthenticationKind::HttpsGcm))
    );
    let names: Vec<_> = RemoteAuthenticationStore::for_repository(&settings, &common).into_keys().collect();
    assert_eq!(names, ["mirror", "origin"]);

    // Git defaults is stored as nothing; the last matching entry wins when R32 left duplicates.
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
