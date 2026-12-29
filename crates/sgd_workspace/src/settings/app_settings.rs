//! Port of `Settings/AppSettings.cs`.
//!
//! The settings file. The R32 fields keep R32's names and JSON shape (System.Text.Json defaults: PascalCase, enums as
//! numbers, members in declaration order, `null`s written) so a file written by either client reads in the other, and
//! one written by the C# app of this project round-trips. Theme, window placement and sidebar width are additions;
//! properties this version does not know are kept in `extra` and written back unchanged, in their order.
//!
//! Reading follows `System.Text.Json`: member names match case-sensitively; a `null` list reads as empty; a member of
//! the wrong type, or a root that is not an object, makes the whole file unusable (`parse` fails); an unknown theme
//! reads as System; a repeated member keeps its last value. Writing adds the computed properties the C# records
//! have (`GitIdentity.IsComplete`, `RecentRepository.Caption`), which R32 reads as well.
//!
//! Deviations: no `Clone` through JSON (derive `Clone`; settings are normalised on every `SettingsStore::update`);
//! numbers inside `extra` go through `serde_json::Number` (`1e5` is written back as `100000.0`); text is written as
//! UTF-8 where .NET escapes non-ASCII characters as `\uXXXX`, both of which read the same.

use chrono::{DateTime, FixedOffset};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::json::{self, Json, OrderedMap};
use super::path_keys::PathKeys;
use crate::platform::ThemePreference;

/// A commit identity as the settings file stores it (C#: `GitIdentity`). sgd_core's `Identity` is the same value without
/// the JSON shape; `From` converts both ways.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
#[derive(Default)]
pub struct GitIdentity {
    #[serde(deserialize_with = "json::nullable_string")]
    pub name: String,
    #[serde(deserialize_with = "json::nullable_string")]
    pub email: String,
}

impl GitIdentity {
    pub fn new(name: impl Into<String>, email: impl Into<String>) -> Self {
        GitIdentity { name: name.into(), email: email.into() }
    }

    pub fn is_complete(&self) -> bool {
        !self.name.trim().is_empty() && !self.email.trim().is_empty()
    }
}

impl From<sgd_core::Identity> for GitIdentity {
    fn from(identity: sgd_core::Identity) -> Self {
        GitIdentity { name: identity.name, email: identity.email }
    }
}

impl From<GitIdentity> for sgd_core::Identity {
    fn from(identity: GitIdentity) -> Self {
        sgd_core::Identity { name: identity.name, email: identity.email }
    }
}

impl Serialize for GitIdentity {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("Name", &self.name)?;
        map.serialize_entry("Email", &self.email)?;
        map.serialize_entry("IsComplete", &self.is_complete())?;
        map.end()
    }
}

/// A server certificate the person chose to trust. Only the identity of the certificate is kept (never a secret).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct TrustedServer {
    #[serde(default, deserialize_with = "json::nullable_string")]
    pub host: String,
    #[serde(default = "TrustedServer::https_port")]
    pub port: u16,
    #[serde(default, deserialize_with = "json::nullable_string")]
    pub fingerprint: String,
}

impl TrustedServer {
    fn https_port() -> u16 {
        443
    }
}

/// How the app signs in to a remote (C#: `GitAuthenticationKind`). Stored as the number: 0 to 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GitAuthenticationKind {
    GitDefaults,
    HttpsGcm,
    OpenSshKey,
    OpenSshAgent,
    Pageant,
    /// A number this version does not know (C# enums keep any number); written back unchanged.
    Unknown(i32),
}

impl GitAuthenticationKind {
    /// A missing `Kind` reads as 0, the C# enum's default.
    fn default() -> Self {
        GitAuthenticationKind::GitDefaults
    }

    pub fn to_number(self) -> i32 {
        match self {
            GitAuthenticationKind::GitDefaults => 0,
            GitAuthenticationKind::HttpsGcm => 1,
            GitAuthenticationKind::OpenSshKey => 2,
            GitAuthenticationKind::OpenSshAgent => 3,
            GitAuthenticationKind::Pageant => 4,
            GitAuthenticationKind::Unknown(number) => number,
        }
    }

    pub fn from_number(number: i32) -> Self {
        match number {
            0 => GitAuthenticationKind::GitDefaults,
            1 => GitAuthenticationKind::HttpsGcm,
            2 => GitAuthenticationKind::OpenSshKey,
            3 => GitAuthenticationKind::OpenSshAgent,
            4 => GitAuthenticationKind::Pageant,
            other => GitAuthenticationKind::Unknown(other),
        }
    }
}

impl Serialize for GitAuthenticationKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i32(self.to_number())
    }
}

impl<'de> Deserialize<'de> for GitAuthenticationKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(GitAuthenticationKind::from_number(i32::deserialize(deserializer)?))
    }
}

/// C#: `GitAuthentication` (in `GitAuthentication.cs`; only the stored shape is here, the validation and the Git
/// arguments belong to sgd_core).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct GitAuthentication {
    #[serde(default = "GitAuthenticationKind::default")]
    pub kind: GitAuthenticationKind,
    #[serde(default)]
    pub client_path: Option<String>,
    #[serde(default)]
    pub key_path: Option<String>,
}

impl GitAuthentication {
    /// The profile Git runs with. A kind this version does not know is refused as the C# refuses it when it builds
    /// the SSH command.
    pub fn to_core(&self) -> anyhow::Result<sgd_core::GitAuthentication> {
        use sgd_core::GitAuthenticationKind as Core;
        let kind = match self.kind {
            GitAuthenticationKind::GitDefaults => Core::GitDefaults,
            GitAuthenticationKind::HttpsGcm => Core::HttpsGcm,
            GitAuthenticationKind::OpenSshKey => Core::OpenSshKey,
            GitAuthenticationKind::OpenSshAgent => Core::OpenSshAgent,
            GitAuthenticationKind::Pageant => Core::Pageant,
            GitAuthenticationKind::Unknown(_) => {
                return Err(anyhow::Error::new(sgd_core::InvalidArgument(
                    "Choose a supported authentication method.".into(),
                )));
            }
        };
        Ok(sgd_core::GitAuthentication { kind, client_path: self.client_path.clone(), key_path: self.key_path.clone() })
    }

    pub fn from_core(authentication: &sgd_core::GitAuthentication) -> Self {
        use sgd_core::GitAuthenticationKind as Core;
        let kind = match authentication.kind {
            Core::GitDefaults => GitAuthenticationKind::GitDefaults,
            Core::HttpsGcm => GitAuthenticationKind::HttpsGcm,
            Core::OpenSshKey => GitAuthenticationKind::OpenSshKey,
            Core::OpenSshAgent => GitAuthenticationKind::OpenSshAgent,
            Core::Pageant => GitAuthenticationKind::Pageant,
        };
        GitAuthentication {
            kind,
            client_path: authentication.client_path.clone(),
            key_path: authentication.key_path.clone(),
        }
    }
}

/// Saved authentication for one remote of one repository (keyed by common directory and remote name).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct SavedRemoteAuthentication {
    #[serde(deserialize_with = "json::nullable_string")]
    pub common_directory: String,
    #[serde(deserialize_with = "json::nullable_string")]
    pub remote: String,
    pub authentication: GitAuthentication,
}

impl Default for SavedRemoteAuthentication {
    fn default() -> Self {
        SavedRemoteAuthentication {
            common_directory: String::new(),
            remote: String::new(),
            authentication: GitAuthentication {
                kind: GitAuthenticationKind::GitDefaults,
                client_path: None,
                key_path: None,
            },
        }
    }
}

/// A registered repository, the same JSON shape as R32's `Recent` entries.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
#[derive(Default)]
pub struct RecentRepository {
    #[serde(deserialize_with = "json::nullable_string")]
    pub common_directory: String,
    #[serde(deserialize_with = "json::nullable_string")]
    pub main_path: String,
    #[serde(deserialize_with = "json::nullable_string")]
    pub checkout_path: String,
    pub alias: Option<String>,
}

impl RecentRepository {
    pub fn new(
        common_directory: impl Into<String>,
        main_path: impl Into<String>,
        checkout_path: impl Into<String>,
        alias: Option<&str>,
    ) -> Self {
        RecentRepository {
            common_directory: common_directory.into(),
            main_path: main_path.into(),
            checkout_path: checkout_path.into(),
            alias: alias.map(String::from),
        }
    }

    /// The alias if set, else the folder name of `main_path`, else the full path (as R32).
    pub fn caption(&self) -> String {
        if let Some(alias) = self.alias.as_deref().filter(|alias| !alias.is_empty()) {
            return alias.to_string();
        }
        let trimmed = self.main_path.trim_end_matches(['/', '\\']);
        let name = file_name(trimmed);
        if name.is_empty() { self.main_path.clone() } else { name.to_string() }
    }
}

impl Serialize for RecentRepository {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(5))?;
        map.serialize_entry("CommonDirectory", &self.common_directory)?;
        map.serialize_entry("MainPath", &self.main_path)?;
        map.serialize_entry("CheckoutPath", &self.checkout_path)?;
        map.serialize_entry("Alias", &self.alias)?;
        map.serialize_entry("Caption", &self.caption())?;
        map.end()
    }
}

/// `Path.GetFileName` for a string: what follows the last separator (also the volume colon on Windows).
pub(crate) fn file_name(path: &str) -> &str {
    let is_separator = |c: char| c == '/' || (cfg!(windows) && (c == '\\' || c == ':'));
    match path.rfind(is_separator) {
        Some(index) => &path[index + 1..],
        None => path,
    }
}

/// The main window when it was closed, in the shape of 0.34.3: `X` and `Y` in pixels of the screen, `Width` and
/// `Height` in device-independent pixels, and whether it was maximized (`shell::restore`, `shell::remember`). `Scale`
/// is one value more: the pixels for one device-independent pixel. 0.34.3 passes over it and writes none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct WindowPlacement {
    #[serde(serialize_with = "json::serialize_f64")]
    pub x: f64,
    #[serde(serialize_with = "json::serialize_f64")]
    pub y: f64,
    #[serde(serialize_with = "json::serialize_f64")]
    pub width: f64,
    #[serde(serialize_with = "json::serialize_f64")]
    pub height: f64,
    pub maximized: bool,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "serialize_scale")]
    pub scale: Option<f64>,
}

fn serialize_scale<S: serde::Serializer>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => json::serialize_f64(value, serializer),
        None => serializer.serialize_none(),
    }
}

impl Default for WindowPlacement {
    fn default() -> Self {
        WindowPlacement { x: 0.0, y: 0.0, width: 0.0, height: 0.0, maximized: false, scale: None }
    }
}

/// A map from repository path keys (compared as `PathKeys` compare) to values, in insertion order: C#'s
/// `Dictionary<string, T>(PathKeys.Comparer)`.
#[derive(Debug, Clone, PartialEq)]
pub struct RepositoryMap<T> {
    entries: Vec<(String, T)>,
}

impl<T> Default for RepositoryMap<T> {
    fn default() -> Self {
        RepositoryMap { entries: Vec::new() }
    }
}

impl<T> RepositoryMap<T> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.position(key).is_some()
    }

    pub fn get(&self, key: &str) -> Option<&T> {
        self.position(key).map(|index| &self.entries[index].1)
    }

    /// Sets the value; an existing key keeps its place and its spelling.
    pub fn insert(&mut self, key: &str, value: T) {
        match self.position(key) {
            Some(index) => self.entries[index].1 = value,
            None => self.entries.push((key.to_string(), value)),
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<T> {
        self.position(key).map(|index| self.entries.remove(index).1)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &T)> {
        self.entries.iter().map(|(key, value)| (key.as_str(), value))
    }

    fn position(&self, key: &str) -> Option<usize> {
        self.entries.iter().position(|(existing, _)| PathKeys::equals(existing, key))
    }
}

/// C#: `AppSettings`.
#[derive(Debug, Clone, PartialEq)]
pub struct AppSettings {
    pub git_path: Option<String>,
    pub editor_path: Option<String>,
    pub default_author_name: Option<String>,
    pub default_author_email: Option<String>,
    pub author_profiles: Vec<GitIdentity>,
    pub author_by_repository: RepositoryMap<GitIdentity>,
    pub remote_authentications: Vec<SavedRemoteAuthentication>,
    /// Origins (`https://host[:port]`: scheme, host and port, lower case) the person approved for signing in with the
    /// Windows account, kept so the question is asked once per origin. Listed in Settings with a way to remove each.
    /// (The file's name for it is `WindowsSignInHosts`; a row that is not an origin approves nothing.)
    pub windows_sign_in_hosts: Vec<String>,
    /// Server certificates the person chose to trust: host, port and the certificate's fingerprint.
    pub trusted_servers: Vec<TrustedServer>,
    pub recent: Vec<RecentRepository>,
    /// Repositories (common directories) whose commit identity is "App default": they follow
    /// `default_author_name`/`default_author_email` as it changes instead of pinning a copy (inconsistency 16). R32
    /// does not know this list and reads these repositories as Automatic.
    pub follow_default_identity: Vec<String>,
    pub theme: ThemePreference,
    pub window: Option<WindowPlacement>,
    pub sidebar_width: Option<f64>,
    /// The comparison layout last chosen: "Unified", "Split" or "Stacked" (history feature; `None` = Split).
    pub comparison_layout: Option<String>,
    /// The last answer to "Speed up Git for this repository" when a repository was added (the Clone checkbox, or Undo
    /// after a silent add). `None` until one is given, which means yes.
    pub speed_up_git: Option<bool>,
    /// The one-time offer to speed up Git for the repositories already in the list was made (whatever the answer).
    pub speed_up_git_offered: bool,
    /// Repositories (common directories) whose "Refresh from file changes" is turned off in Repository settings: every
    /// refresh reads their working folder in full. On for the rest (the built-in engine's speed-up). Written only
    /// when it lists one, so the C# edition's files keep their shape.
    pub refresh_from_file_changes_off: Vec<String>,
    /// Settings' "Check for updates": ask GitHub for the latest release at most once a day. On unless turned off;
    /// never used by the Microsoft Store edition, which the Store updates.
    pub check_for_updates: bool,
    /// When the update check last asked GitHub, whatever the answer: the next request waits 24 hours from it.
    pub last_update_check: Option<DateTime<FixedOffset>>,
    /// The release tag "Skip this version" was chosen for (`v0.35.0`): that release is not offered again.
    pub skipped_update: Option<String>,
    /// Properties written by a later version, in file order; preserved on save.
    pub extra: Vec<(String, Json)>,
}

impl Default for AppSettings {
    fn default() -> Self {
        AppSettings {
            git_path: None,
            editor_path: None,
            default_author_name: None,
            default_author_email: None,
            author_profiles: Vec::new(),
            author_by_repository: RepositoryMap::new(),
            remote_authentications: Vec::new(),
            windows_sign_in_hosts: Vec::new(),
            trusted_servers: Vec::new(),
            recent: Vec::new(),
            follow_default_identity: Vec::new(),
            theme: ThemePreference::System,
            window: None,
            sidebar_width: None,
            comparison_layout: None,
            speed_up_git: None,
            speed_up_git_offered: false,
            refresh_from_file_changes_off: Vec::new(),
            check_for_updates: true,
            last_update_check: None,
            skipped_update: None,
            extra: Vec::new(),
        }
    }
}

/// Why a settings text could not be read: it is not JSON, its root is not an object, or a member has the wrong type.
pub type SettingsParseError = serde_json::Error;

impl AppSettings {
    /// A property written by a later version, by name.
    pub fn extra_value(&self, name: &str) -> Option<&Json> {
        self.extra.iter().find(|(key, _)| key == name).map(|(_, value)| value)
    }

    pub fn serialize(&self) -> String {
        serde_json::to_string(self).expect("settings serialize to JSON")
    }

    /// Parses settings JSON and normalises it (C#: `Parse`). A root that is `null` or not an object is an error here,
    /// where C# answers `null` for the literal `null`: both leave the file unusable for the caller.
    pub fn parse(text: &str) -> Result<AppSettings, SettingsParseError> {
        let Json::Object(members) = serde_json::from_str::<Json>(text)? else {
            return Err(serde::de::Error::custom("the settings file is not a JSON object"));
        };
        let mut settings = AppSettings::default();
        for (name, value) in members {
            settings.read_member(name, value)?;
        }
        settings.normalize();
        Ok(settings)
    }

    fn read_member(&mut self, name: String, value: Json) -> Result<(), serde_json::Error> {
        fn list<T: serde::de::DeserializeOwned>(value: &Json) -> Result<Vec<T>, serde_json::Error> {
            Ok(value.to::<Option<Vec<T>>>()?.unwrap_or_default())
        }
        match name.as_str() {
            "GitPath" => self.git_path = value.to()?,
            "EditorPath" => self.editor_path = value.to()?,
            "DefaultAuthorName" => self.default_author_name = value.to()?,
            "DefaultAuthorEmail" => self.default_author_email = value.to()?,
            "AuthorProfiles" => self.author_profiles = list(&value)?,
            "AuthorByRepository" => {
                let map: OrderedMap<Option<GitIdentity>> = value.to()?;
                self.author_by_repository = RepositoryMap::new();
                for (key, identity) in map.0 {
                    if let Some(identity) = identity {
                        self.author_by_repository.insert(&key, identity);
                    }
                }
            }
            "RemoteAuthentications" => self.remote_authentications = list(&value)?,
            "WindowsSignInHosts" => {
                self.windows_sign_in_hosts = list::<Option<String>>(&value)?.into_iter().flatten().collect();
            }
            "TrustedServers" => self.trusted_servers = list(&value)?,
            "Recent" => self.recent = list(&value)?,
            "FollowDefaultIdentity" => {
                self.follow_default_identity = list::<Option<String>>(&value)?.into_iter().flatten().collect();
            }
            "Theme" => self.theme = read_theme(&value),
            "Window" => self.window = value.to()?,
            "SidebarWidth" => self.sidebar_width = value.to()?,
            "ComparisonLayout" => self.comparison_layout = value.to()?,
            "SpeedUpGit" => self.speed_up_git = value.to()?,
            "SpeedUpGitOffered" => self.speed_up_git_offered = value.to()?,
            "RefreshFromFileChangesOff" => {
                self.refresh_from_file_changes_off = list::<Option<String>>(&value)?.into_iter().flatten().collect();
            }
            "CheckForUpdates" => self.check_for_updates = value.to()?,
            "LastUpdateCheck" => {
                self.last_update_check = match value.to::<Option<String>>()? {
                    None => None,
                    Some(text) => Some(
                        json::parse_date(&text)
                            .ok_or_else(|| serde::de::Error::custom(format!("'{text}' is not a date and time")))?,
                    ),
                }
            }
            "SkippedUpdate" => self.skipped_update = value.to()?,
            _ => match self.extra.iter_mut().find(|(key, _)| *key == name) {
                Some(existing) => existing.1 = value,
                None => self.extra.push((name, value)),
            },
        }
        Ok(())
    }

    /// Remembers that the person approved signing in to the server `origin` names (`https://host[:port]`) with the
    /// Windows account. Anything that is not an origin (a bare host name) is not remembered.
    pub fn approve_windows_sign_in(&mut self, origin: &str) {
        let Some(origin) = sgd_core::normalize_origin(origin) else { return };
        if !self.windows_sign_in_hosts.contains(&origin) {
            self.windows_sign_in_hosts.push(origin);
        }
    }

    /// Forgets the approval for `origin`; true when there was one.
    pub fn forget_windows_sign_in(&mut self, origin: &str) -> bool {
        let wanted = sgd_core::normalize_origin(origin).unwrap_or_else(|| origin.trim().to_ascii_lowercase());
        let before = self.windows_sign_in_hosts.len();
        self.windows_sign_in_hosts.retain(|known| !known.eq_ignore_ascii_case(&wanted));
        self.windows_sign_in_hosts.len() != before
    }

    /// The approvals that are origins: what the engine is given and what Settings lists.
    pub fn windows_sign_in_origins(&self) -> Vec<String> {
        self.windows_sign_in_hosts.iter().filter_map(|known| sgd_core::normalize_origin(known)).collect()
    }

    /// Remembers the certificate the person trusted for `host`:`port` (one per server: a new one replaces the old).
    pub fn trust_server(&mut self, host: &str, port: u16, fingerprint: &str) {
        let host = host.trim().to_ascii_lowercase();
        self.trusted_servers.retain(|known| !(known.host == host && known.port == port));
        self.trusted_servers.push(TrustedServer { host, port, fingerprint: fingerprint.to_string() });
    }

    /// Forgets the trust for `host`:`port`; true when there was one.
    pub fn forget_trusted_server(&mut self, host: &str, port: u16) -> bool {
        let before = self.trusted_servers.len();
        self.trusted_servers.retain(|known| !(known.host.eq_ignore_ascii_case(host.trim()) && known.port == port));
        self.trusted_servers.len() != before
    }

    /// Applies R32's read rules: repository keys are normalised and paths without a name are dropped.
    pub fn normalize(&mut self) {
        let mut follow: Vec<String> = Vec::new();
        for path in &self.follow_default_identity {
            if path.trim().is_empty() {
                continue;
            }
            let normalized = PathKeys::normalize(path);
            if !follow.iter().any(|existing| PathKeys::equals(existing, &normalized)) {
                follow.push(normalized);
            }
        }
        self.follow_default_identity = follow;
        let mut off: Vec<String> = Vec::new();
        for path in &self.refresh_from_file_changes_off {
            let normalized = PathKeys::normalize(path);
            if !path.trim().is_empty() && !off.iter().any(|existing| PathKeys::equals(existing, &normalized)) {
                off.push(normalized);
            }
        }
        self.refresh_from_file_changes_off = off;
        let mut authors = RepositoryMap::new();
        for (key, identity) in self.author_by_repository.iter() {
            authors.insert(&PathKeys::normalize(key), identity.clone());
        }
        self.author_by_repository = authors;
    }
}

/// The theme as the C# converter reads it: a name in any case ("dark"); a number, another type or an unknown name
/// reads as System.
fn read_theme(value: &Json) -> ThemePreference {
    let Some(text) = value.as_str() else { return ThemePreference::System };
    // `Enum.TryParse` trims the text and refuses numbers.
    match text.trim().to_lowercase().as_str() {
        "system" => ThemePreference::System,
        "light" => ThemePreference::Light,
        "dark" => ThemePreference::Dark,
        _ => ThemePreference::System,
    }
}

impl Serialize for AppSettings {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let authors = AuthorsOnDisk(&self.author_by_repository);
        let last_check = self.last_update_check.as_ref().map(json::format_date);
        let sidebar = self.sidebar_width.map(WholeNumber);
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("GitPath", &self.git_path)?;
        map.serialize_entry("EditorPath", &self.editor_path)?;
        map.serialize_entry("DefaultAuthorName", &self.default_author_name)?;
        map.serialize_entry("DefaultAuthorEmail", &self.default_author_email)?;
        map.serialize_entry("AuthorProfiles", &self.author_profiles)?;
        map.serialize_entry("AuthorByRepository", &authors)?;
        map.serialize_entry("RemoteAuthentications", &self.remote_authentications)?;
        map.serialize_entry("WindowsSignInHosts", &self.windows_sign_in_hosts)?;
        map.serialize_entry("TrustedServers", &self.trusted_servers)?;
        map.serialize_entry("Recent", &self.recent)?;
        map.serialize_entry("FollowDefaultIdentity", &self.follow_default_identity)?;
        map.serialize_entry("Theme", self.theme.name())?;
        map.serialize_entry("Window", &self.window)?;
        map.serialize_entry("SidebarWidth", &sidebar)?;
        map.serialize_entry("ComparisonLayout", &self.comparison_layout)?;
        map.serialize_entry("SpeedUpGit", &self.speed_up_git)?;
        map.serialize_entry("SpeedUpGitOffered", &self.speed_up_git_offered)?;
        if !self.refresh_from_file_changes_off.is_empty() {
            map.serialize_entry("RefreshFromFileChangesOff", &self.refresh_from_file_changes_off)?;
        }
        map.serialize_entry("CheckForUpdates", &self.check_for_updates)?;
        map.serialize_entry("LastUpdateCheck", &last_check)?;
        map.serialize_entry("SkippedUpdate", &self.skipped_update)?;
        for (key, value) in &self.extra {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

struct AuthorsOnDisk<'a>(&'a RepositoryMap<GitIdentity>);

impl Serialize for AuthorsOnDisk<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, identity) in self.0.iter() {
            map.serialize_entry(key, identity)?;
        }
        map.end()
    }
}

struct WholeNumber(f64);

impl Serialize for WholeNumber {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        json::serialize_f64(&self.0, serializer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::settings::test_fixtures::R32_JSON;

    #[test]
    fn r32_json_reads_and_the_unknown_member_is_kept() {
        let settings = AppSettings::parse(R32_JSON).unwrap();
        assert_eq!(settings.git_path.as_deref(), Some("C:\\Program Files\\Git\\cmd\\git.exe"));
        assert_eq!(settings.recent.len(), 2);
        assert_eq!(settings.recent[1].alias, None);
        // The fixture holds Windows paths; only Windows splits them at the backslash.
        if cfg!(windows) {
            assert_eq!(settings.recent[1].caption(), "other");
        }
        assert_eq!(settings.remote_authentications[0].authentication.kind, GitAuthenticationKind::OpenSshKey);
        assert_eq!(settings.remote_authentications[1].authentication.client_path, None);
        assert_eq!(settings.theme, ThemePreference::System);
        assert_eq!(
            settings.extra_value("FutureSetting").and_then(|value| value.get("Value")).and_then(Json::as_str),
            Some("kept")
        );
        assert!(settings.check_for_updates);
    }

    #[test]
    fn stored_authentication_converts_to_the_profile_git_runs_with() {
        let stored = GitAuthentication {
            kind: GitAuthenticationKind::OpenSshKey,
            client_path: Some("C:/Tools/ssh.exe".into()),
            key_path: Some("C:/Keys/id_ed25519".into()),
        };
        let core = stored.to_core().unwrap();
        assert_eq!(core.kind, sgd_core::GitAuthenticationKind::OpenSshKey);
        assert_eq!(GitAuthentication::from_core(&core), stored);
        let unknown = GitAuthentication { kind: GitAuthenticationKind::Unknown(9), client_path: None, key_path: None };
        let error = unknown.to_core().unwrap_err();
        assert!(error.is::<sgd_core::InvalidArgument>());
        assert_eq!(error.to_string(), "Choose a supported authentication method.");
    }

    #[test]
    fn serialization_follows_the_dotnet_shape_and_order() {
        let mut settings = AppSettings { git_path: Some("git".into()), ..Default::default() };
        settings.author_profiles.push(GitIdentity::new("Robin Example", "robin@example.invalid"));
        settings.recent.push(RecentRepository::new("c/.git", "c", "c", Some("orchard")));
        settings.window =
            Some(WindowPlacement { x: 10.0, y: 20.5, width: 1270.0, height: 810.0, maximized: true, scale: None });
        settings.sidebar_width = Some(400.0);
        settings.extra.push(("FutureSetting".into(), serde_json::from_str(r#"{"Value":"kept"}"#).unwrap()));
        let expected = concat!(
            r#"{"GitPath":"git","EditorPath":null,"DefaultAuthorName":null,"DefaultAuthorEmail":null,"#,
            r#""AuthorProfiles":[{"Name":"Robin Example","Email":"robin@example.invalid","IsComplete":true}],"#,
            r#""AuthorByRepository":{},"RemoteAuthentications":[],"WindowsSignInHosts":[],"TrustedServers":[],"#,
            r#""Recent":[{"CommonDirectory":"c/.git","MainPath":"c","CheckoutPath":"c","Alias":"orchard","Caption":"orchard"}],"#,
            r#""FollowDefaultIdentity":[],"Theme":"System","#,
            r#""Window":{"X":10,"Y":20.5,"Width":1270,"Height":810,"Maximized":true},"SidebarWidth":400,"#,
            r#""ComparisonLayout":null,"SpeedUpGit":null,"SpeedUpGitOffered":false,"CheckForUpdates":true,"#,
            r#""LastUpdateCheck":null,"SkippedUpdate":null,"FutureSetting":{"Value":"kept"}}"#,
        );
        assert_eq!(settings.serialize(), expected);
        assert_eq!(AppSettings::parse(expected).unwrap(), settings);
    }

    /// "Refresh from file changes" turned off is kept per repository, and the key is written only when it lists one
    /// (the file keeps the C# edition's shape otherwise).
    #[test]
    fn refresh_from_file_changes_off_round_trips_and_is_written_only_when_used() {
        let mut settings = AppSettings::default();
        assert!(!settings.serialize().contains("RefreshFromFileChangesOff"));
        crate::settings::RepositoryPreferences::set_refresh_from_file_changes(
            &mut settings,
            "C:/dev/orchard/.git",
            false,
        );
        let text = settings.serialize();
        assert!(text.contains("RefreshFromFileChangesOff"), "{text}");
        let read = AppSettings::parse(&text).unwrap();
        assert!(!crate::settings::RepositoryPreferences::refreshes_from_file_changes(&read, "C:/dev/orchard/.git"));
        assert!(crate::settings::RepositoryPreferences::refreshes_from_file_changes(&read, "C:/dev/meadow/.git"));
        crate::settings::RepositoryPreferences::set_refresh_from_file_changes(
            &mut settings,
            "C:/dev/orchard/.git",
            true,
        );
        assert!(!settings.serialize().contains("RefreshFromFileChangesOff"));
    }

    #[test]
    fn invalid_content_is_refused_the_way_system_text_json_refuses_it() {
        for text in [
            "",
            "null",
            "[1, 2]",
            "42",
            r#"{"Recent": [ {"CommonDirectory": "#,
            r#"{"SpeedUpGitOffered": null}"#,
            r#"{"GitPath": 5}"#,
            r#"{"Recent": {}}"#,
            r#"{"LastUpdateCheck": "soon"}"#,
        ] {
            assert!(AppSettings::parse(text).is_err(), "{text}");
        }
        // Null lists, a null optional and unknown or differently cased names are fine.
        let settings =
            AppSettings::parse(r#"{"AuthorProfiles": null, "Recent": null, "gitpath": "x", "GitPath": null}"#).unwrap();
        assert!(settings.author_profiles.is_empty() && settings.recent.is_empty());
        assert_eq!(settings.git_path, None);
        assert_eq!(settings.extra_value("gitpath").and_then(Json::as_str), Some("x"));
        // The last of a repeated member wins.
        assert_eq!(AppSettings::parse(r#"{"GitPath": "a", "GitPath": "b"}"#).unwrap().git_path.as_deref(), Some("b"));
    }

    #[test]
    fn the_theme_reads_a_name_in_any_case_and_everything_else_as_system() {
        let theme = |value: &str| AppSettings::parse(&format!(r#"{{"Theme": {value}}}"#)).unwrap().theme;
        assert_eq!(theme(r#""Dark""#), ThemePreference::Dark);
        assert_eq!(theme(r#""light""#), ThemePreference::Light);
        assert_eq!(theme(r#"" Dark ""#), ThemePreference::Dark);
        for value in [r#""Purple""#, "3", "null", r#""1""#, "true", "[]"] {
            assert_eq!(theme(value), ThemePreference::System, "{value}");
        }
    }

    #[test]
    fn repository_keys_are_normalised_on_parse() {
        let settings = AppSettings::parse(
            r#"{"FollowDefaultIdentity": ["C:/dev/a/", "  ", "c:\\dev\\A", null],
                "AuthorByRepository": {"C:/dev/b/.git/": {"Name": "N", "Email": "e@example.invalid"}}}"#,
        )
        .unwrap();
        if cfg!(windows) {
            assert_eq!(settings.follow_default_identity, vec!["C:\\dev\\a"]);
            assert!(settings.author_by_repository.contains_key("C:\\dev\\b\\.git"));
            assert!(settings.author_by_repository.contains_key("c:\\DEV\\b\\.git"));
        }
    }

    #[test]
    fn dates_and_unknown_authentication_numbers_round_trip() {
        let text = r#"{"LastUpdateCheck":"2026-12-05T13:14:15.5+00:00","RemoteAuthentications":[{"CommonDirectory":"c","Remote":"o","Authentication":{"Kind":9}}]}"#;
        let settings = AppSettings::parse(text).unwrap();
        assert_eq!(settings.remote_authentications[0].authentication.kind, GitAuthenticationKind::Unknown(9));
        let written = settings.serialize();
        assert!(written.contains(r#""LastUpdateCheck":"2026-12-05T13:14:15.5+00:00""#), "{written}");
        assert!(written.contains(r#""Authentication":{"Kind":9,"ClientPath":null,"KeyPath":null}"#), "{written}");
    }

    // C#: SettingsStoreTests.Clone_is_deep.
    #[test]
    fn clone_is_deep() {
        let mut settings = AppSettings { git_path: Some("git".into()), ..Default::default() };
        settings.recent.push(RecentRepository::new("c", "m", "k", None));
        let mut copy = settings.clone();
        copy.recent.clear();
        copy.git_path = Some("other".into());
        assert_eq!(settings.recent.len(), 1);
        assert_eq!(settings.git_path.as_deref(), Some("git"));
    }

    #[test]
    fn captions_fall_back_from_alias_to_folder_to_path() {
        assert_eq!(RecentRepository::new("c", "/home/a/orchard/", "k", Some("favourite")).caption(), "favourite");
        assert_eq!(RecentRepository::new("c", "/home/a/orchard/", "k", Some("")).caption(), "orchard");
        assert_eq!(RecentRepository::new("c", "/", "k", None).caption(), "/");
        assert_eq!(RecentRepository::new("c", "", "k", None).caption(), "");
    }

    #[test]
    fn windows_sign_in_approvals_and_trusted_servers_round_trip_and_can_be_removed() {
        let mut settings = AppSettings::default();
        settings.approve_windows_sign_in(" HTTPS://TFS.Example.com ");
        settings.approve_windows_sign_in("https://tfs.example.com:443");
        settings.approve_windows_sign_in("tfs.example.com");
        settings.approve_windows_sign_in("http://tfs.example.com");
        settings.trust_server("Git.Example.com", 8443, "SHA256:one");
        settings.trust_server("git.example.com", 8443, "SHA256:two");
        settings.trust_server("git.example.com", 443, "SHA256:other");
        assert_eq!(
            settings.windows_sign_in_hosts,
            ["https://tfs.example.com", "http://tfs.example.com"],
            "an origin each; the bare host name approved nothing"
        );
        assert_eq!(settings.trusted_servers.len(), 2, "one certificate per host and port");
        let text = settings.serialize();
        let read = AppSettings::parse(&text).unwrap();
        assert_eq!(read.windows_sign_in_hosts, ["https://tfs.example.com", "http://tfs.example.com"]);
        assert_eq!(read.trusted_servers, settings.trusted_servers);
        assert!(!text.to_lowercase().contains("password"), "nothing secret in the file");
        let mut read = read;
        assert!(read.forget_windows_sign_in("https://TFS.example.com"));
        assert!(!read.forget_windows_sign_in("https://tfs.example.com"));
        assert_eq!(read.windows_sign_in_hosts, ["http://tfs.example.com"], "the other scheme is another approval");
        assert!(read.forget_trusted_server("git.example.com", 8443));
        assert_eq!(read.trusted_servers.len(), 1);
    }

    #[test]
    fn a_file_without_the_new_lists_reads_as_empty() {
        let settings = AppSettings::parse(r#"{"GitPath":null}"#).unwrap();
        assert!(settings.windows_sign_in_hosts.is_empty() && settings.trusted_servers.is_empty());
    }
}
