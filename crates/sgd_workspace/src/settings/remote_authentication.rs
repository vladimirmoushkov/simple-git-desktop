//! Remote URL shapes, the authentication modes, the rules that fit a mode to a URL, the saved mode per (repository,
//! remote) and the per-repository data kept in settings.
//!
//! The built-in network engine signs in itself, so a mode says only which credentials it tries first:
//!
//! | Mode | What the engine does |
//! | --- | --- |
//! | Automatic | The SSH configuration, the agent and the default keys for SSH; a saved or asked-for sign-in for HTTPS. |
//! | HTTPS · account name | The same, as this account (the user name goes into the sign-in question and the saved-sign-in lookup). |
//! | SSH · private key file | That key only; its passphrase is asked for when it has one. |
//! | SSH · agent (OpenSSH or Pageant) | The keys of the running agent: the OpenSSH agent, Pageant on Windows, `SSH_AUTH_SOCK`. |
//!
//! No SSH client program, no Plink and no Git Credential Manager is involved. A choice saved by an older version still
//! loads: "Pageant" reads as the agent mode, a saved client path is ignored, and "HTTPS · Git Credential Manager" is the
//! account-name mode. The mode applies only to the remote it was saved for. No secret is involved: only the mode and
//! the key file path are known to the app; passphrases and tokens are asked for in the sign-in dialogs and kept in the
//! engine's session or the system's credential store.

use std::collections::BTreeMap;

use gpui::{App, Entity};
use sgd_core::url_scheme_and_host;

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

/// One of the modes, with its label and a sentence about it. C#: `AuthenticationMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthenticationMode {
    pub kind: GitAuthenticationKind,
    pub name: &'static str,
    pub description: &'static str,
}

impl AuthenticationMode {
    pub const GIT_DEFAULTS: AuthenticationMode = AuthenticationMode {
        kind: GitAuthenticationKind::GitDefaults,
        name: "Automatic",
        description: "Uses your SSH configuration, your SSH agent and default keys, and the sign-in saved for the server. Asks when it needs something.",
    };
    pub const HTTPS_GCM: AuthenticationMode = AuthenticationMode {
        kind: GitAuthenticationKind::HttpsGcm,
        name: "HTTPS · account name",
        description: "Signs in to this HTTPS remote as the account you name. The password or token is asked for once and can be saved in the system's credential store.",
    };
    pub const OPEN_SSH_KEY: AuthenticationMode = AuthenticationMode {
        kind: GitAuthenticationKind::OpenSshKey,
        name: "SSH · private key file",
        description: "Uses this key only. You are asked for its passphrase if it has one.",
    };
    pub const OPEN_SSH_AGENT: AuthenticationMode = AuthenticationMode {
        kind: GitAuthenticationKind::OpenSshAgent,
        name: "SSH · agent (OpenSSH or Pageant)",
        description: "Uses the keys of the running agent: the OpenSSH agent, Pageant on Windows, or the agent SSH_AUTH_SOCK names.",
    };

    /// The modes offered on an OS (the same four everywhere: the engine needs no SSH client program).
    pub fn for_os(_os: OsFamily) -> Vec<AuthenticationMode> {
        vec![Self::GIT_DEFAULTS, Self::HTTPS_GCM, Self::OPEN_SSH_KEY, Self::OPEN_SSH_AGENT]
    }

    /// The mode a saved kind shows as: Pageant is the agent mode; a kind this version does not know reads as
    /// Automatic.
    pub fn of(kind: GitAuthenticationKind) -> AuthenticationMode {
        match kind {
            GitAuthenticationKind::HttpsGcm => Self::HTTPS_GCM,
            GitAuthenticationKind::OpenSshKey => Self::OPEN_SSH_KEY,
            GitAuthenticationKind::OpenSshAgent | GitAuthenticationKind::Pageant => Self::OPEN_SSH_AGENT,
            _ => Self::GIT_DEFAULTS,
        }
    }
}

impl std::fmt::Display for AuthenticationMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name)
    }
}

/// Authentication rules for every OS: how a mode fits a URL. C#: `AuthenticationRules`.
pub struct AuthenticationRules;

impl AuthenticationRules {
    /// The first problem with this mode for this URL, or `None`. The key file is checked with `probe` (call off the UI
    /// thread with the real probe).
    pub fn problem(authentication: Option<&GitAuthentication>, url: &str, probe: &dyn SystemProbe) -> Option<String> {
        let authentication = authentication.filter(|a| a.kind != GitAuthenticationKind::GitDefaults)?;
        if authentication.kind == GitAuthenticationKind::HttpsGcm {
            return if RemoteUrls::is_https(url) {
                None
            } else {
                Some("Choose an HTTPS URL to sign in with an account name.".into())
            };
        }
        if !RemoteUrls::is_ssh(url) {
            return Some("Choose an SSH URL for this authentication method.".into());
        }
        if matches!(authentication.kind, GitAuthenticationKind::OpenSshKey) {
            let key = authentication.key_path.as_deref();
            if !(OsPaths::is_absolute(probe.os(), key) && key.is_some_and(|key| probe.file_exists(key))) {
                return Some("Choose an existing private key file.".into());
            }
        }
        None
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
            GitAuthenticationKind::OpenSshKey => GitAuthentication { client_path: None, ..authentication.clone() },
            // Pageant is the agent mode now; a client path an older version saved is dropped.
            GitAuthenticationKind::OpenSshAgent | GitAuthenticationKind::Pageant => {
                GitAuthentication { kind: GitAuthenticationKind::OpenSshAgent, client_path: None, key_path: None }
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
        Self::set_refresh_from_file_changes(settings, common_directory, true);
    }

    /// Repository settings' "Refresh from file changes" (on unless turned off for this repository).
    pub fn refreshes_from_file_changes(settings: &AppSettings, common_directory: &str) -> bool {
        !settings
            .refresh_from_file_changes_off
            .iter()
            .any(|off| PathKeys::same(Some(off.as_str()), Some(common_directory)))
    }

    /// Turns "Refresh from file changes" on or off for a repository.
    pub fn set_refresh_from_file_changes(settings: &mut AppSettings, common_directory: &str, on: bool) {
        settings
            .refresh_from_file_changes_off
            .retain(|off| !PathKeys::same(Some(off.as_str()), Some(common_directory)));
        if !on {
            settings.refresh_from_file_changes_off.push(PathKeys::normalize(common_directory));
        }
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
