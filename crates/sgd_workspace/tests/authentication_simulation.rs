//! Port of `AuthenticationSimulationTests.cs`: simulated authentication (no network, no real credentials). Each mode
//! is sent through the route the app uses (`TransportRoute` and Core) to a fake `git` that records its arguments and
//! environment, and to real Git with a fake `ssh` or `plink` that records how Git invoked it. Git runs with an empty
//! temporary global configuration and no system configuration, so the user's Git configuration and credential store
//! are never read or changed. Real HTTPS, SSH, GCM and security-key sign-ins are out of scope.
//!
//! The environment of the Git under test is passed to Core (`Git::with_environment`), never set on the test process.

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use common::Sandbox;
use sgd_core::{Cancel, Git, Remote, RepositoryLocation};
use sgd_workspace::platform::{OsFamily, OsInfo};
use sgd_workspace::settings::{AuthenticationRules, GitAuthentication, GitAuthenticationKind, TransportRoute};

struct Simulation {
    sandbox: Sandbox,
    os: OsFamily,
}

impl Simulation {
    fn new(name: &str) -> Simulation {
        let sandbox = Sandbox::new(name);
        std::fs::write(sandbox.path(&["global.gitconfig"]), "").unwrap();
        Simulation { sandbox, os: OsInfo::current() }
    }

    fn log_path(&self) -> PathBuf {
        self.sandbox.path(&["invocations.log"])
    }

    fn isolated_environment(&self) -> Vec<(String, String)> {
        let text = |path: PathBuf| path.to_string_lossy().into_owned();
        vec![
            ("SIMPLE_GIT_DESKTOP_FAKE_LOG".into(), text(self.log_path())),
            ("GIT_CONFIG_GLOBAL".into(), text(self.sandbox.path(&["global.gitconfig"]))),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            ("SSH_AUTH_SOCK".into(), text(self.sandbox.path(&["agent.sock"]))),
        ]
    }

    /// The route the app takes for `authentication`. A mode Core refuses (Pageant outside Windows) used to get a Git
    /// with its own environment; the built-in engine has no Git program to give one to, so the app's route is now
    /// `Unsupported` there. The simulation keeps its own command Git for that case (test tooling), with the test's
    /// isolated environment standing in for the inherited one, under the route's own variables.
    fn route(&self, session: &Git, git: &Path, authentication: Option<&GitAuthentication>) -> TransportRoute {
        match TransportRoute::for_session(session, authentication, self.os) {
            Ok(route) => route,
            Err(error) => {
                assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
                let mut environment: HashMap<String, String> = self.isolated_environment().into_iter().collect();
                environment.extend(AuthenticationRules::setup(authentication, self.os).unwrap().environment);
                TransportRoute {
                    git: Git::with_environment(git.to_path_buf(), environment),
                    authentication: None,
                    uses_own_environment: true,
                }
            }
        }
    }

    /// A script under `bin`, a batch file on Windows.
    fn script(&self, name: &str, windows_batch: &str, posix: &str) -> PathBuf {
        let windows = self.os == OsFamily::Windows;
        let path = self.sandbox.path(&["bin", &if windows { format!("{name}.cmd") } else { name.to_string() }]);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = if windows {
            windows_batch.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            posix.replace("\r\n", "\n")
        };
        std::fs::write(&path, text).unwrap();
        make_executable(&path);
        path
    }

    /// A shell-script SSH client (Git runs `GIT_SSH_COMMAND` through its POSIX shell, also on Windows).
    fn fake_ssh(&self, name: &str) -> PathBuf {
        let path = self
            .sandbox
            .path(&["bin", &if self.os == OsFamily::Windows { format!("{name}.exe") } else { name.into() }]);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            "#!/bin/sh\n\
             printf 'CLIENT %s\\n' \"$0\" >> \"$SIMPLE_GIT_DESKTOP_FAKE_LOG\"\n\
             printf 'ARGS %s\\n' \"$*\" >> \"$SIMPLE_GIT_DESKTOP_FAKE_LOG\"\n\
             printf 'SOCK %s\\n' \"$SSH_AUTH_SOCK\" >> \"$SIMPLE_GIT_DESKTOP_FAKE_LOG\"\n\
             echo \"fake ssh: connection refused\" >&2\n\
             exit 255\n",
        )
        .unwrap();
        make_executable(&path);
        path
    }

    fn key(&self) -> PathBuf {
        let key = self.sandbox.path(&["keys", "id_ed25519"]);
        std::fs::create_dir_all(key.parent().unwrap()).unwrap();
        std::fs::write(&key, "not a real key").unwrap();
        key
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.log_path()).unwrap_or_default()
    }

    // ------------------------------------------------------------------ fake git: what reaches Git

    fn fake_git(&self) -> PathBuf {
        self.script(
            "git",
            "@echo off\n\
             echo ARGS %*>>\"%SIMPLE_GIT_DESKTOP_FAKE_LOG%\"\n\
             echo SSH [%GIT_SSH_COMMAND%]>>\"%SIMPLE_GIT_DESKTOP_FAKE_LOG%\"\n\
             echo VARIANT [%GIT_SSH_VARIANT%]>>\"%SIMPLE_GIT_DESKTOP_FAKE_LOG%\"\n\
             echo git version 2.99.0\n",
            "#!/bin/sh\n\
             printf 'ARGS %s\\n' \"$*\" >> \"$SIMPLE_GIT_DESKTOP_FAKE_LOG\"\n\
             printf 'SSH [%s]\\n' \"$GIT_SSH_COMMAND\" >> \"$SIMPLE_GIT_DESKTOP_FAKE_LOG\"\n\
             printf 'VARIANT [%s]\\n' \"$GIT_SSH_VARIANT\" >> \"$SIMPLE_GIT_DESKTOP_FAKE_LOG\"\n\
             echo git version 2.99.0\n",
        )
    }

    fn check_through_route(&self, authentication: GitAuthentication) -> String {
        let _ = std::fs::remove_file(self.log_path());
        let fake = self.fake_git();
        let session = Git::with_environment(fake.clone(), self.isolated_environment());
        let route = self.route(&session, &fake, Some(&authentication));
        let root = self.sandbox.root.clone();
        let location = RepositoryLocation {
            common_directory: root.clone(),
            git_directory: root.clone(),
            worktree_path: Some(root),
            is_bare: false,
        };
        route.git.check_remote(&location, "origin", &Cancel::new(), route.authentication.as_ref()).unwrap();
        self.log()
    }

    // ------------------------------------------------------------------ real git: how Git then runs the client

    fn repository_with_remote(&self, url: &str, account: &str) -> (Git, RepositoryLocation) {
        let git = common::git_executable();
        let setup = Git::with_environment(git, self.isolated_environment());
        let location = setup.initialize(&self.sandbox.path(&["repo"])).unwrap();
        setup
            .save_remote(&location, &Remote { name: "origin".into(), url: url.into(), account: account.into() }, true)
            .unwrap();
        (setup, location)
    }

    fn real_check(&self, authentication: GitAuthentication, url: &str) -> String {
        let _ = std::fs::remove_file(self.log_path());
        let (session, location) = self.repository_with_remote(url, "");
        let route = self.route(&session, &common::git_executable(), Some(&authentication));
        let error = route
            .git
            .check_remote(&location, "origin", &Cancel::new(), route.authentication.as_ref())
            .expect_err("the fake client refuses the connection");
        assert!(error.to_string().contains("fake ssh: connection refused"), "{error}");
        self.log()
    }

    fn arguments_line(log: &str) -> String {
        let lines: Vec<&str> = log.lines().filter(|line| line.starts_with("ARGS ")).collect();
        assert_eq!(lines.len(), 1, "one client invocation: {log}");
        lines[0].to_string()
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) {}

fn authentication(kind: GitAuthenticationKind, client: Option<&Path>, key: Option<&Path>) -> GitAuthentication {
    GitAuthentication {
        kind,
        client_path: client.map(|path| path.to_string_lossy().into_owned()),
        key_path: key.map(|path| path.to_string_lossy().into_owned()),
    }
}

#[test]
fn git_defaults_adds_nothing() {
    let simulation = Simulation::new("git_defaults_adds_nothing");
    let log = simulation.check_through_route(authentication(GitAuthenticationKind::GitDefaults, None, None));
    assert!(log.contains("ls-remote -- origin HEAD"), "{log}");
    assert!(!log.contains("credential.helper"), "{log}");
    assert!(log.contains("SSH []"), "{log}");
}

#[test]
fn gcm_mode_resets_helpers_and_uses_the_manager_only_for_that_command() {
    let simulation = Simulation::new("gcm_mode_resets_helpers");
    // A batch file's `%*` shows the arguments as Rust quoted them for it (`-c "credential.helper="`); Git itself gets
    // them unquoted, so the quotes are dropped before comparing.
    let log =
        simulation.check_through_route(authentication(GitAuthenticationKind::HttpsGcm, None, None)).replace('"', "");
    assert!(log.contains("-c credential.helper= -c credential.helper=manager ls-remote -- origin HEAD"), "{log}");
    assert!(log.contains("SSH []"), "{log}");
}

#[test]
fn key_mode_reaches_git_as_ssh_command_with_identities_only() {
    let simulation = Simulation::new("key_mode_reaches_git");
    let ssh = simulation.fake_ssh("ssh");
    let key = simulation.key();
    let log = simulation.check_through_route(authentication(GitAuthenticationKind::OpenSshKey, Some(&ssh), Some(&key)));
    let quote = |path: &Path| AuthenticationRules::quote(&path.to_string_lossy(), simulation.os);
    assert!(log.contains(&format!("SSH [{} -o IdentitiesOnly=yes -i {}]", quote(&ssh), quote(&key))), "{log}");
    assert!(log.contains("VARIANT [ssh]"), "{log}");
    assert!(!log.contains("credential.helper"), "{log}");
}

#[test]
fn agent_mode_passes_only_the_client() {
    let simulation = Simulation::new("agent_mode_passes_only_the_client");
    let ssh = simulation.fake_ssh("ssh");
    let log = simulation.check_through_route(authentication(GitAuthenticationKind::OpenSshAgent, Some(&ssh), None));
    assert!(
        log.contains(&format!("SSH [{}]", AuthenticationRules::quote(&ssh.to_string_lossy(), simulation.os))),
        "{log}"
    );
    assert!(log.contains("VARIANT [ssh]"), "{log}");
}

#[test]
fn pageant_mode_uses_plink_batch_on_windows() {
    let simulation = Simulation::new("pageant_mode_uses_plink_batch");
    if simulation.os != OsFamily::Windows {
        return;
    }
    let plink = simulation.fake_ssh("plink");
    let log = simulation.check_through_route(authentication(GitAuthenticationKind::Pageant, Some(&plink), None));
    assert!(
        log.contains(&format!(
            "SSH [{} -agent -batch]",
            AuthenticationRules::quote(&plink.to_string_lossy(), simulation.os)
        )),
        "{log}"
    );
    assert!(log.contains("VARIANT [plink]"), "{log}");
}

#[test]
fn real_git_runs_the_chosen_client_with_the_key_and_keeps_host_key_checks() {
    let simulation = Simulation::new("real_git_runs_the_chosen_client");
    let ssh = simulation.fake_ssh("ssh");
    let key = simulation.key();
    let log = simulation.real_check(
        authentication(GitAuthenticationKind::OpenSshKey, Some(&ssh), Some(&key)),
        "git@example.invalid:owner/orchard.git",
    );
    assert!(log.contains("CLIENT "), "{log}");
    let args = Simulation::arguments_line(&log);
    assert!(args.contains("-o IdentitiesOnly=yes -i "), "{args}");
    let key_text = key.to_string_lossy().into_owned();
    assert!(
        args.contains(&if simulation.os == OsFamily::Windows { key_text.replace('\\', "/") } else { key_text }),
        "{args}"
    );
    assert!(args.contains("git@example.invalid"), "{args}");
    assert!(args.contains("git-upload-pack 'owner/orchard.git'"), "{args}");
    assert!(!args.contains("StrictHostKeyChecking"), "{args}");
}

#[test]
fn real_git_agent_mode_keeps_the_inherited_agent_socket() {
    let simulation = Simulation::new("real_git_agent_mode_keeps");
    let ssh = simulation.fake_ssh("ssh");
    let log = simulation.real_check(
        authentication(GitAuthenticationKind::OpenSshAgent, Some(&ssh), None),
        "ssh://git@example.invalid:2222/owner/orchard.git",
    );
    let args = Simulation::arguments_line(&log);
    assert!(args.contains("-p 2222"), "{args}");
    assert!(!args.contains("IdentitiesOnly"), "{args}");
    let socket = simulation.sandbox.path(&["agent.sock"]).to_string_lossy().replace('\\', "/");
    assert!(log.replace('\\', "/").contains(&format!("SOCK {socket}")), "{log}");
}

#[test]
fn real_git_runs_plink_with_pageant_flags_and_the_plink_port_option() {
    let simulation = Simulation::new("real_git_runs_plink");
    if simulation.os != OsFamily::Windows {
        return;
    }
    let plink = simulation.fake_ssh("plink");
    let log = simulation.real_check(
        authentication(GitAuthenticationKind::Pageant, Some(&plink), None),
        "ssh://git@example.invalid:2222/owner/orchard.git",
    );
    let args = Simulation::arguments_line(&log);
    assert!(args.starts_with("ARGS -agent -batch"), "{args}");
    assert!(args.contains("-P 2222"), "{args}"); // plink spells the port option -P
}

#[test]
fn the_https_account_is_the_url_user_name_and_no_password_is_stored() {
    let simulation = Simulation::new("the_https_account_is_the_url_user_name");
    let (session, location) = simulation.repository_with_remote("https://github.com/owner/orchard.git", "alex-work");
    let remote = session.get_remote(&location, "origin").unwrap();
    assert_eq!(remote.account, "alex-work");
    assert_eq!(remote.url, "https://github.com/owner/orchard.git");
    let config = std::fs::read_to_string(location.git_directory.join("config")).unwrap();
    assert!(config.contains("url = https://alex-work@github.com/owner/orchard.git"), "{config}");
    let refused = session.save_remote(
        &location,
        &Remote {
            name: "origin".into(),
            url: "https://alex:secret@github.com/owner/orchard.git".into(),
            account: String::new(),
        },
        false,
    );
    assert!(refused.is_err());
}
