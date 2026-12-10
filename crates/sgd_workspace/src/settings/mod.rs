//! Settings: the file, its location, the store, commit identities and the Git discovery that reads them.
//! Port of `Settings/` (the dialogs' settings come with their workflows).
//!
//! The file is the C# app's: the same folder, name, JSON shape and write behaviour (see `app_settings`).

mod app_settings;
mod commit_identities;
pub(crate) mod json;
mod path_keys;
mod release_version;
mod saved_git_discovery;
mod settings_location;
mod settings_store;
#[cfg(test)]
mod test_fixtures;
mod update_check;

pub use app_settings::{
    AppSettings, GitAuthentication, GitAuthenticationKind, GitIdentity, RecentRepository, RepositoryMap,
    SavedRemoteAuthentication, SettingsParseError, WindowPlacement,
};
pub use commit_identities::{
    CommitIdentities, ConfiguredGitAuthor, DetectedIdentity, RepositoryIdentityChoice, ResolvedIdentity,
};
pub use json::Json;
pub use path_keys::PathKeys;
pub use release_version::ReleaseVersion;
pub use saved_git_discovery::SavedGitDiscovery;
pub use settings_location::{SettingsLocation, SettingsProblem};
pub use settings_store::{SettingsChanged, SettingsStore};
pub use update_check::{AvailableUpdate, ReleaseInfo, UpdateCheck, UpdateCheckOutcome, UpdateChecked};
