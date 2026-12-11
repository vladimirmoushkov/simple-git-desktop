//! Settings: the file, its location, the store, commit identities and the Git discovery that reads them.
//! Port of `Settings/` (the dialogs' settings come with their workflows).
//!
//! The file is the C# app's: the same folder, name, JSON shape and write behaviour (see `app_settings`).

mod app_settings;
mod authentication_fields;
mod authentication_form_field;
#[cfg(test)]
mod authentication_tests;
mod commit_identities;
mod diagnostics_report;
#[cfg(test)]
mod diagnostics_tests;
mod github_accounts_dialog;
mod identities_dialog;
mod identity_editor;
pub(crate) mod json;
mod path_keys;
mod release_version;
mod remote_authentication;
#[cfg(test)]
mod remote_dialog_tests;
mod repository_settings_dialog;
mod saved_git_discovery;
mod settings_dialog;
#[cfg(test)]
mod settings_dialog_tests;
mod settings_feature;
mod settings_host;
mod settings_location;
mod settings_store;
mod sign_in_watch;
mod speed_up_feature;
#[cfg(test)]
mod test_fixtures;
#[cfg(test)]
mod test_host;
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

pub use authentication_fields::{AuthenticationFields, AuthenticationFieldsChanged};
pub use authentication_form_field::{AuthenticationFormField, SettingsAuthenticationChoice};
pub use diagnostics_report::{DiagnosticsFacts, DiagnosticsReport, ProcessFacts, RepositoryDiagnostics};
pub use github_accounts_dialog::{GitCredentialManagerAccounts, GitHubAccounts, GitHubAccountsDialog};
pub use identities_dialog::{IdentitiesDialog, IdentityFormDialog};
pub use identity_editor::{IdentityEditor, IdentityEntry};
pub use remote_authentication::{
    AuthenticationMode, AuthenticationRules, RemoteAuthenticationStore, RemoteUrls, RepositoryPreferences,
    TransportRoute, TransportSetup,
};
pub use repository_settings_dialog::{
    RemoteChoice, RepositorySettingsDialog, SPEED_UP_LABEL, WorkContext, speed_up_hint,
};
pub use settings_dialog::{IdentityChoice, SettingsDialog};
pub use settings_feature::{
    DIAGNOSTICS_COPIED_NOTICE, DIAGNOSTICS_READ_LIMIT, SETTINGS_WITH_TOOLS_DESCRIPTION, SettingsFeature, SettingsParts,
};
pub use settings_host::{
    CoreSpeedUpRead, DiagnosticsCopied, DiagnosticsSignal, OpenCheckout, SettingsHost, SettingsShell, SharedFuture,
    SpeedUpRead, ready_shared,
};
pub use sign_in_watch::{Mirror, SignInWatch};
pub use speed_up_feature::{CoreSpeedUpGit, SpeedUpFeature, SpeedUpGit, WaitingWatch};
