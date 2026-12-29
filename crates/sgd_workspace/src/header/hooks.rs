//! The seams to the settings feature (`SettingsFeature`): what `HeaderActions` asks of it.
//!
//! C#: `HeaderActions` holds the `SettingsFeature` and calls `SpeedUp.AfterAddedAsync`, `ForgetRepository`,
//! `AuthenticationFor`, and the title bar's `AuthenticationChoice` slot (`IAuthenticationChoice`). The Rust header
//! owns what it can do from the settings file itself (the saved authentication per remote through
//! `RemoteAuthenticationStore`, the remembered speed-up answer, the registry entries); everything else is a method
//! here with a default that does nothing, so the header works without a settings feature. `SettingsFeature`
//! implements `HeaderHooks`; `ShellViewModel::attach_settings` hands it to `attach_header_actions`.

use gpui::{App, Entity};
use sgd_core::{GitAuthentication, GitAuthenticationKind};

use crate::settings::{AuthenticationFields, RecentRepository};
use crate::workflow::WorkspaceSession;

/// What the header asks of the settings feature. Every method has the behaviour of "no settings feature yet".
pub trait HeaderHooks {
    /// After a repository was added: Git's speed-ups (`silent`: Add existing and Initialize, which offer Undo in the
    /// notice and apply only when the remembered answer is yes; otherwise the Clone box was ticked). C#:
    /// `SpeedUp.AfterAddedAsync`.
    fn speed_up_after_added(&self, _session: &WorkspaceSession, _silent: bool, _cx: &mut App) {}

    /// A repository was removed from the list: forget its saved identity (the registry entry and the saved
    /// authentication are forgotten by the header). C#: `SettingsFeature.ForgetRepository` (identity part).
    fn forget_repository(&self, _common_directory: &str, _cx: &mut App) {}

    /// The authentication fields of a new clone dialog. C#: `TitleBarViewModel.AuthenticationChoice`.
    fn clone_authentication(&self, _cx: &mut App) -> Option<Entity<AuthenticationFields>> {
        None
    }

    /// Opens "Add remote…" (`settings.configureRemote`); false when there is no such command or it did not run.
    fn configure_remote(&self, _cx: &mut App) -> bool {
        false
    }

    /// Opens Repository settings for a registered repository (the repository flyout's row action), or for the open
    /// one when `entry` is `None`. False when it did not open.
    fn open_repository_settings(&self, _entry: Option<RecentRepository>, _cx: &mut App) -> bool {
        false
    }

    /// A transport that can open a sign-in prompt or wait for a security-key touch. C#:
    /// `AuthenticationRules.MayPrompt`.
    fn may_prompt(&self, authentication: Option<&GitAuthentication>, url: Option<&str>) -> bool {
        default_may_prompt(authentication, url)
    }
}

/// The hooks of a shell without a settings feature.
pub struct NoHeaderHooks;

impl HeaderHooks for NoHeaderHooks {}

/// C#: `AuthenticationRules.MayPrompt`.
pub fn default_may_prompt(authentication: Option<&GitAuthentication>, url: Option<&str>) -> bool {
    match authentication.map(|authentication| authentication.kind) {
        Some(
            GitAuthenticationKind::HttpsGcm
            | GitAuthenticationKind::Pageant
            | GitAuthenticationKind::OpenSshAgent
            | GitAuthenticationKind::OpenSshKey,
        ) => true,
        _ => url.is_none_or(|url| is_https(url) || is_ssh(url)),
    }
}

fn is_https(url: &str) -> bool {
    let url = url.trim().to_ascii_lowercase();
    url.starts_with("https://") || url.starts_with("http://")
}

/// Same rule as Core: `ssh://host/…`, or `[user@]host:path` with no scheme and no drive letter.
fn is_ssh(url: &str) -> bool {
    let url = url.trim();
    if url.is_empty() {
        return false;
    }
    if let Some(rest) = url.strip_prefix("ssh://") {
        return !rest.is_empty() && !rest.starts_with('/');
    }
    let rooted = url.starts_with('/') || url.starts_with('\\');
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
