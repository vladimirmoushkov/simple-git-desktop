//! Port of `Settings/RemoteAuthentication.cs`: remote URL shapes, the five authentication modes, the rules that fit a
//! mode to a URL and give the Git arguments of each mode, the route a remote command takes, the saved mode per
//! (repository, remote) and the per-repository data kept in settings.
//!
//! The mode applies only to the Git process for that remote (passed per command, never written to Git configuration).
//! Host-key verification stays on: nothing here disables `StrictHostKeyChecking` or replaces known_hosts, and Plink
//! runs with `-batch` so an unknown host key fails instead of being accepted. No secret is involved: only the mode,
//! the client path and the key file path are known to the app; passphrases, PINs and tokens stay with OpenSSH,
//! Pageant or Git Credential Manager.
//!
//! Deviations: C# has one `GitAuthentication` class; Rust has the stored one (`settings::GitAuthentication`, which
//! also keeps a kind this version does not know) and Core's. This layer works with the stored one and converts
//! (`to_core`) where it calls Core. `TransportRoute::for_session` returns `anyhow::Result` where C# throws
//! `InvalidOperationException`.

use std::collections::BTreeMap;

use gpui::{App, Entity};
use sgd_core::{Git, InvalidArgument, url_scheme_and_host};

use super::{
    AppSettings, CommitIdentities, GitAuthentication, GitAuthenticationKind, PathKeys, SavedRemoteAuthentication,
    SettingsStore,
};
use crate::platform::{OsFamily, OsPaths, SystemProbe};

/// Remote URL shapes: HTTPS, SSH (`ssh://` or scp-like `user@host:path`), GitHub. C#: `RemoteUrls`.
pub struct RemoteUrls;

impl RemoteUrls {
    pub fn is_https(url: &str) -> bool {
        url_scheme_and_host(url.trim()).is_some_and(|(scheme, _)| scheme == "https")
    }

    pub fn is_github_https(url: &str) -> bool {
        url_scheme_and_host(url.trim()).is_some_and(|(scheme, host)| scheme == "https" && host == "github.com")
    }

    /// Same rule as Core: `ssh://host/…`, or `[user@]host:path` with no scheme and no drive letter.
    pub fn is_ssh(url: &str) -> bool {
        let url = url.trim();
        if url.is_empty() {
            return false;
        }
        if let Some((scheme, host)) = url_scheme_and_host(url)
            && scheme == "ssh"
        {
            return !host.is_empty();
        }
        let rooted = if cfg!(windows) { url.starts_with(['/', '\\']) } else { url.starts_with('/') };
        if url.contains("://") || rooted || url.chars().nth(1) == Some(':') {
            return false;
        }
        let colon = url.find(':');
        let slash = url.find(['/', '\\']);
        match colon {
            Some(colon) => {
                colon > 0
                    && colon < url.len() - 1
                    && slash.is_none_or(|slash| colon < slash)
                    && !url[..colon].contains([' ', '\t'])
            }
            None => false,
        }
    }
}

/// One of the modes, with its label (R32's wording) and a sentence about it. C#: `AuthenticationMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthenticationMode {
    pub kind: GitAuthenticationKind,
    pub name: &'static str,
    pub description: &'static str,
}

impl AuthenticationMode {
    pub const GIT_DEFAULTS: AuthenticationMode = AuthenticationMode {
        kind: GitAuthenticationKind::GitDefaults,
        name: "Git defaults",
        description: "Uses your Git configuration and its credential and SSH helpers.",
    };
    pub const HTTPS_GCM: AuthenticationMode = AuthenticationMode {
        kind: GitAuthenticationKind::HttpsGcm,
        name: "HTTPS · Git Credential Manager",
        description: "Git Credential Manager signs in through the browser and keeps the credential in the system store.",
    };
    pub const OPEN_SSH_KEY: AuthenticationMode = AuthenticationMode {
        kind: GitAuthenticationKind::OpenSshKey,
        name: "OpenSSH · private key file",
        description: "Uses this key only. A running agent can supply its passphrase.",
    };
    pub const OPEN_SSH_AGENT: AuthenticationMode = AuthenticationMode {
        kind: GitAuthenticationKind::OpenSshAgent,
        name: "OpenSSH · agent or security key",
        description: "Uses the SSH agent, your SSH configuration and security-key identities.",
    };
    pub const PAGEANT: AuthenticationMode = AuthenticationMode {
        kind: GitAuthenticationKind::Pageant,
        name: "Plink · Pageant or YubiKey",
        description: "Uses PuTTY's Plink with the keys loaded in Pageant, including a PIV-backed YubiKey.",
    };

    /// The modes offered on an OS: PuTTY Pageant/Plink is Windows-only. C#: `For`.
    pub fn for_os(os: OsFamily) -> Vec<AuthenticationMode> {
        let mut modes = vec![Self::GIT_DEFAULTS, Self::HTTPS_GCM, Self::OPEN_SSH_KEY, Self::OPEN_SSH_AGENT];
        if os == OsFamily::Windows {
            modes.push(Self::PAGEANT);
        }
        modes
    }

    /// C#: `Of`; a kind this version does not know reads as Git defaults.
    pub fn of(kind: GitAuthenticationKind) -> AuthenticationMode {
        match kind {
            GitAuthenticationKind::HttpsGcm => Self::HTTPS_GCM,
            GitAuthenticationKind::OpenSshKey => Self::OPEN_SSH_KEY,
            GitAuthenticationKind::OpenSshAgent => Self::OPEN_SSH_AGENT,
            GitAuthenticationKind::Pageant => Self::PAGEANT,
            _ => Self::GIT_DEFAULTS,
        }
    }
}

impl std::fmt::Display for AuthenticationMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name)
    }
}

/// What Git needs to use a mode: `-c` arguments before the command and environment variables. C#: `TransportSetup`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TransportSetup {
    pub config_arguments: Vec<String>,
    pub environment: BTreeMap<String, String>,
}

impl TransportSetup {
    /// C#: `TransportSetup.None`.
    pub fn none() -> Self {
        Self::default()
    }
}

/// Authentication rules for every OS: validation against the URL, and the Git arguments and environment of each
/// mode. C#: `AuthenticationRules`.
pub struct AuthenticationRules;

impl AuthenticationRules {
    /// The first problem with this mode for this URL, or `None`. File checks use `probe` (call off the UI thread
    /// with the real probe). Messages match Core's.
    pub fn problem(authentication: Option<&GitAuthentication>, url: &str, probe: &dyn SystemProbe) -> Option<String> {
        let authentication = authentication.filter(|a| a.kind != GitAuthenticationKind::GitDefaults)?;
        if authentication.kind == GitAuthenticationKind::HttpsGcm {
            return if RemoteUrls::is_https(url) {
                None
            } else {
                Some("Choose an HTTPS URL for Git Credential Manager.".into())
            };
        }
        if authentication.kind == GitAuthenticationKind::Pageant && probe.os() != OsFamily::Windows {
            return Some("PuTTY Pageant is available on Windows only.".into());
        }
        if !RemoteUrls::is_ssh(url) {
            return Some("Choose an SSH URL for this authentication method.".into());
        }
        if !Self::is_client(authentication.client_path.as_deref(), probe) {
            return Some("Choose an installed SSH client executable.".into());
        }
        if authentication.kind == GitAuthenticationKind::OpenSshKey {
            let key = authentication.key_path.as_deref();
            if !(OsPaths::is_absolute(probe.os(), key) && key.is_some_and(|key| probe.file_exists(key))) {
                return Some("Choose an existing private key file.".into());
            }
        }
        None
    }

    /// An existing, fully qualified program (an `.exe` on Windows).
    pub fn is_client(path: Option<&str>, probe: &dyn SystemProbe) -> bool {
        let Some(path) = path else { return false };
        OsPaths::is_absolute(probe.os(), Some(path))
            && probe.file_exists(path)
            && (probe.os() != OsFamily::Windows || extension(path).eq_ignore_ascii_case(".exe"))
    }

    /// Git arguments and environment for a mode on an OS (the same values Core passes on Windows):
    ///
    /// - Git defaults: nothing.
    /// - HTTPS · GCM: `-c credential.helper= -c credential.helper=manager` (the account hint is the user name in
    ///   the remote URL).
    /// - OpenSSH key: `GIT_SSH_COMMAND='client' -o IdentitiesOnly=yes -i 'key'`, `GIT_SSH_VARIANT=ssh`.
    /// - OpenSSH agent: `GIT_SSH_COMMAND='client'`, `GIT_SSH_VARIANT=ssh` (the agent comes from the Windows service
    ///   or the inherited `SSH_AUTH_SOCK`).
    /// - Pageant (Windows): `GIT_SSH_COMMAND='plink' -agent -batch`, `GIT_SSH_VARIANT=plink`.
    pub fn setup(authentication: Option<&GitAuthentication>, os: OsFamily) -> Result<TransportSetup, InvalidArgument> {
        let refused = |text: &str| InvalidArgument(text.to_string());
        let Some(authentication) = authentication.filter(|a| a.kind != GitAuthenticationKind::GitDefaults) else {
            return Ok(TransportSetup::none());
        };
        if authentication.kind == GitAuthenticationKind::HttpsGcm {
            return Ok(TransportSetup {
                config_arguments: ["-c", "credential.helper=", "-c", "credential.helper=manager"]
                    .map(String::from)
                    .into(),
                environment: BTreeMap::new(),
            });
        }
        let client_path = authentication.client_path.as_deref().filter(|path| !path.trim().is_empty());
        let Some(client_path) = client_path else { return Err(refused("Choose an installed SSH client executable.")) };
        let client = Self::quote(client_path, os);
        let key_path = authentication.key_path.as_deref().filter(|path| !path.trim().is_empty());
        let command = match authentication.kind {
            GitAuthenticationKind::OpenSshKey => match key_path {
                Some(key) => format!("{client} -o IdentitiesOnly=yes -i {}", Self::quote(key, os)),
                None => return Err(refused("Choose an existing private key file.")),
            },
            GitAuthenticationKind::OpenSshAgent => client,
            GitAuthenticationKind::Pageant if os == OsFamily::Windows => format!("{client} -agent -batch"),
            GitAuthenticationKind::Pageant => return Err(refused("PuTTY Pageant is available on Windows only.")),
            _ => return Err(refused("Choose a supported authentication method.")),
        };
        let variant = if authentication.kind == GitAuthenticationKind::Pageant { "plink" } else { "ssh" };
        Ok(TransportSetup {
            config_arguments: Vec::new(),
            environment: BTreeMap::from([
                ("GIT_SSH_COMMAND".to_string(), command),
                ("GIT_SSH_VARIANT".to_string(), variant.to_string()),
            ]),
        })
    }

    /// A path for `GIT_SSH_COMMAND`, which Git runs through a POSIX shell: single-quoted, with forward slashes on
    /// Windows (Git for Windows' shell reads backslashes as escapes).
    pub fn quote(path: &str, os: OsFamily) -> String {
        let path = if os == OsFamily::Windows { path.replace('\\', "/") } else { path.to_string() };
        format!("'{}'", path.replace('\'', "'\"'\"'"))
    }

    /// Whether Core can run this mode itself. Core accepts an executable SSH client on every OS (`.exe` on Windows,
    /// an execute permission elsewhere), so every mode goes straight to Core except Pageant outside Windows, which
    /// Core refuses (only that case still uses `TransportRoute`'s own environment).
    pub fn core_supports(authentication: Option<&GitAuthentication>, os: OsFamily) -> bool {
        !matches!(authentication, Some(GitAuthentication { kind: GitAuthenticationKind::Pageant, .. }))
            || os == OsFamily::Windows
    }

    /// A transport that can open a sign-in prompt or wait for a security-key touch.
    pub fn may_prompt(authentication: Option<&GitAuthentication>, url: Option<&str>) -> bool {
        match authentication.map(|a| a.kind) {
            Some(
                GitAuthenticationKind::HttpsGcm
                | GitAuthenticationKind::Pageant
                | GitAuthenticationKind::OpenSshAgent
                | GitAuthenticationKind::OpenSshKey,
            ) => true,
            _ => url.is_none_or(|url| RemoteUrls::is_https(url) || RemoteUrls::is_ssh(url)),
        }
    }
}

/// `Path.GetExtension` of a path as text: the last `.` of the file name and what follows it ("" when none).
fn extension(path: &str) -> &str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match name.rfind('.') {
        Some(index) if index + 1 < name.len() => &name[index..],
        _ => "",
    }
}

/// The Git instance and the Core authentication to use for one remote command. Where Core handles the mode (always
/// on Windows; Git defaults and GCM everywhere) it is the session's Git with the saved mode. Otherwise (Pageant
/// outside Windows) it is a Git instance whose environment carries `AuthenticationRules::setup`, used only for that
/// command. C#: `TransportRoute`.
pub struct TransportRoute {
    pub git: Git,
    pub authentication: Option<sgd_core::GitAuthentication>,
    pub uses_own_environment: bool,
}

impl TransportRoute {
    /// C#: `For`. Blocking only in `GitAuthentication::to_core`'s checks (none): cheap.
    pub fn for_session(
        session: &Git,
        authentication: Option<&GitAuthentication>,
        os: OsFamily,
    ) -> anyhow::Result<TransportRoute> {
        let authentication = authentication.filter(|a| a.kind != GitAuthenticationKind::GitDefaults);
        if AuthenticationRules::core_supports(authentication, os) {
            let core = authentication.map(GitAuthentication::to_core).transpose()?;
            return Ok(TransportRoute { git: session.clone(), authentication: core, uses_own_environment: false });
        }
        // A mode Core does not handle itself needs another program's environment around a Git program: the built-in
        // engine has no such program, so the route is not available (yet).
        Err(anyhow::Error::new(sgd_core::Unsupported {
            operation: "Remote commands with this authentication mode".into(),
            requirement: "the mode needs a Git program, and the built-in Git engine does not run one".into(),
        }))
    }
}

/// Saved authentication per (repository common directory, remote), R32's list and rules: the last matching entry
/// wins, and Git defaults is stored as no entry. Only the mode and local paths are stored, never a secret.
/// C#: `RemoteAuthenticationStore`.
pub struct RemoteAuthenticationStore;

impl RemoteAuthenticationStore {
    pub fn get(settings: &AppSettings, common_directory: &str, remote: &str) -> Option<GitAuthentication> {
        settings
            .remote_authentications
            .iter()
            .rev()
            .find(|item| PathKeys::same(Some(&item.common_directory), Some(common_directory)) && item.remote == remote)
            .map(|item| item.authentication.clone())
    }

    /// Every saved mode of a repository by remote name: pass it to Core's fetch, pull and push.
    pub fn for_repository(settings: &AppSettings, common_directory: &str) -> BTreeMap<String, GitAuthentication> {
        let mut modes = BTreeMap::new();
        // Later entries replace earlier ones: the last wins.
        for item in &settings.remote_authentications {
            if PathKeys::same(Some(&item.common_directory), Some(common_directory)) {
                modes.insert(item.remote.clone(), item.authentication.clone());
            }
        }
        modes
    }

    pub fn set(
        settings: &mut AppSettings,
        common_directory: &str,
        remote: &str,
        authentication: Option<&GitAuthentication>,
    ) {
        settings.remote_authentications.retain(|item| {
            !(PathKeys::same(Some(&item.common_directory), Some(common_directory)) && item.remote == remote)
        });
        if let Some(authentication) = authentication.filter(|a| a.kind != GitAuthenticationKind::GitDefaults) {
            settings.remote_authentications.push(SavedRemoteAuthentication {
                common_directory: PathKeys::normalize(common_directory),
                remote: remote.to_string(),
                authentication: Self::normalize(authentication),
            });
        }
    }

    /// Stores a mode (for example after a clone) and schedules the save. UI thread.
    pub fn save(
        store: &Entity<SettingsStore>,
        common_directory: &str,
        remote: &str,
        authentication: Option<&GitAuthentication>,
        cx: &mut App,
    ) {
        store.update(cx, |store, cx| {
            store.update_in(cx, |settings| Self::set(settings, common_directory, remote, authentication))
        });
    }

    pub fn forget(settings: &mut AppSettings, common_directory: &str) {
        settings
            .remote_authentications
            .retain(|item| !PathKeys::same(Some(&item.common_directory), Some(common_directory)));
    }

    /// Keeps only the fields the mode uses (no stale key path after switching to the agent).
    pub fn normalize(authentication: &GitAuthentication) -> GitAuthentication {
        match authentication.kind {
            GitAuthenticationKind::HttpsGcm => {
                GitAuthentication { kind: GitAuthenticationKind::HttpsGcm, client_path: None, key_path: None }
            }
            GitAuthenticationKind::OpenSshKey => authentication.clone(),
            GitAuthenticationKind::OpenSshAgent | GitAuthenticationKind::Pageant => {
                GitAuthentication { key_path: None, ..authentication.clone() }
            }
            _ => GitAuthentication { kind: GitAuthenticationKind::GitDefaults, client_path: None, key_path: None },
        }
    }
}

/// Per-repository data kept in settings besides the registry entry. C#: `RepositoryPreferences`.
pub struct RepositoryPreferences;

impl RepositoryPreferences {
    /// Clears a repository's saved commit identity choice and every saved remote authentication (call when it is
    /// removed from the list; inconsistency 10). Schedules the save. UI thread.
    pub fn forget(store: &Entity<SettingsStore>, common_directory: &str, cx: &mut App) {
        store.update(cx, |store, cx| store.update_in(cx, |settings| Self::forget_in(settings, common_directory)));
    }

    /// As `forget` on a settings object (inside `SettingsStore::update`).
    pub fn forget_in(settings: &mut AppSettings, common_directory: &str) {
        CommitIdentities::forget(settings, common_directory);
        RemoteAuthenticationStore::forget(settings, common_directory);
    }

    /// Sets the alias of a registered repository (empty clears it). Returns false when it is not registered.
    pub fn set_alias(settings: &mut AppSettings, common_directory: &str, alias: Option<&str>) -> bool {
        let Some(entry) = settings
            .recent
            .iter_mut()
            .find(|entry| PathKeys::same(Some(&entry.common_directory), Some(common_directory)))
        else {
            return false;
        };
        entry.alias = alias.map(str::trim).filter(|alias| !alias.is_empty()).map(String::from);
        true
    }
}
