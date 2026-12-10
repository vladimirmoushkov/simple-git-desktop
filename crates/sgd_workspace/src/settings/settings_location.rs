//! Port of `Settings/SettingsLocation.cs`.
//!
//! Where the settings live, and what a first run imports when `file` does not exist yet: the settings of the
//! pre-release builds (`pre_release_import`), else R32's (`r32_import`, Windows). Each is read once and never written,
//! moved or deleted, so the older builds stay usable side by side.

use std::path::{Path, PathBuf};

use crate::platform::{OsFamily, OsInfo};

/// C#: `SettingsLocation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsLocation {
    pub file: PathBuf,
    pub r32_import: Option<PathBuf>,
    pub pre_release_import: Option<PathBuf>,
}

impl SettingsLocation {
    /// Moves the settings file; Core then keeps its Git-locations cache next to it.
    pub const OVERRIDE_VARIABLE: &'static str = "SIMPLE_GIT_DESKTOP_SETTINGS_PATH";

    /// The settings folder on every OS; it holds `FILE_NAME`.
    pub const FOLDER: &'static str = "SimpleGitDesktop";
    pub const FILE_NAME: &'static str = "settings.json";

    /// The pre-release builds' folder; on Windows R32 keeps its settings.json in the same folder.
    pub const PRE_RELEASE_FOLDER: &'static str = "GitWorktreeClient";
    /// The pre-release builds' file on Windows (elsewhere it is settings.json).
    pub const PRE_RELEASE_WINDOWS_FILE: &'static str = "desktop-settings.json";

    /// A location with no imports (what tests and the override give).
    pub fn new(file: impl Into<PathBuf>) -> Self {
        SettingsLocation { file: file.into(), r32_import: None, pre_release_import: None }
    }

    pub fn with_r32_import(mut self, path: impl Into<PathBuf>) -> Self {
        self.r32_import = Some(path.into());
        self
    }

    pub fn with_pre_release_import(mut self, path: impl Into<PathBuf>) -> Self {
        self.pre_release_import = Some(path.into());
        self
    }

    /// The location for this process: the override variable, else the per-OS default.
    ///
    /// The user folders come from the environment (`USERPROFILE` and `LOCALAPPDATA` on Windows, `HOME` elsewhere), where
    /// .NET asks the OS for them.
    pub fn resolve() -> SettingsLocation {
        let environment = |name: &str| std::env::var_os(name).map(|value| value.to_string_lossy().into_owned());
        let os = OsInfo::current();
        let (home_variable, home) = if os == OsFamily::Windows { ("USERPROFILE", "") } else { ("HOME", "") };
        let home = environment(home_variable).unwrap_or_else(|| home.to_string());
        let local = environment("LOCALAPPDATA").unwrap_or_default();
        Self::resolve_with(&environment, os, &home, &local)
    }

    /// * `SIMPLE_GIT_DESKTOP_SETTINGS_PATH` when it is fully qualified (no import).
    /// * Windows: `%LOCALAPPDATA%\SimpleGitDesktop\settings.json`; imports the pre-release `desktop-settings.json`,
    ///   else R32's `settings.json`, both in `GitWorktreeClient`.
    /// * macOS: `~/Library/Application Support/SimpleGitDesktop/settings.json`; imports the pre-release file beside it.
    /// * Linux: `$XDG_CONFIG_HOME/SimpleGitDesktop/settings.json`, default `~/.config`; imports the pre-release file
    ///   beside it.
    pub fn resolve_with(
        environment: &dyn Fn(&str) -> Option<String>,
        os: OsFamily,
        home: &str,
        local_app_data: &str,
    ) -> SettingsLocation {
        if let Some(path) = environment(Self::OVERRIDE_VARIABLE).filter(|path| !path.trim().is_empty())
            && is_fully_qualified(&path)
        {
            return SettingsLocation::new(path);
        }
        let root: PathBuf = match os {
            OsFamily::Windows => PathBuf::from(local_app_data),
            OsFamily::MacOs => Path::new(home).join("Library").join("Application Support"),
            OsFamily::Linux => match environment("XDG_CONFIG_HOME") {
                Some(xdg) if !xdg.is_empty() && is_rooted(&xdg) => PathBuf::from(xdg),
                _ => Path::new(home).join(".config"),
            },
        };
        let file = root.join(Self::FOLDER).join(Self::FILE_NAME);
        let old = root.join(Self::PRE_RELEASE_FOLDER);
        if os == OsFamily::Windows {
            SettingsLocation {
                file,
                r32_import: Some(old.join(Self::FILE_NAME)),
                pre_release_import: Some(old.join(Self::PRE_RELEASE_WINDOWS_FILE)),
            }
        } else {
            SettingsLocation { file, r32_import: None, pre_release_import: Some(old.join(Self::FILE_NAME)) }
        }
    }
}

/// `Path.IsPathFullyQualified`: a drive and a root, a UNC path, or (elsewhere) a leading `/`.
fn is_fully_qualified(path: &str) -> bool {
    Path::new(path).is_absolute()
}

/// `Path.IsPathRooted`, for the machine the settings are resolved for: a leading separator, or on Windows a drive.
fn is_rooted(path: &str) -> bool {
    let mut chars = path.chars();
    let first = chars.next();
    first == Some('/') || cfg!(windows) && (first == Some('\\') || first.is_some() && chars.next() == Some(':'))
}

/// A settings file that could not be used as it was; `preserved_path` holds the original.
/// C#: `SettingsProblem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsProblem {
    pub message: String,
    pub preserved_path: Option<PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn env(values: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let values: Vec<(String, String)> = values.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |key| values.iter().find(|(name, _)| name == key).map(|(_, value)| value.clone())
    }

    // The pre-release builds' folder (and R32's on Windows), spelled out here to pin the contract.
    const PRE_RELEASE_FOLDER_NAME: &str = "GitWorktreeClient";

    // C#: SettingsStoreTests.Resolves_the_default_location_and_the_imports_per_os.
    #[test]
    fn resolves_the_default_location_and_the_imports_per_os() {
        let local = r"C:\Users\a\AppData\Local";
        let windows = SettingsLocation::resolve_with(&env(&[]), OsFamily::Windows, r"C:\Users\a", local);
        assert_eq!(windows.file, Path::new(local).join("SimpleGitDesktop").join("settings.json"));
        assert_eq!(
            windows.pre_release_import,
            Some(Path::new(local).join(PRE_RELEASE_FOLDER_NAME).join("desktop-settings.json"))
        );
        assert_eq!(windows.r32_import, Some(Path::new(local).join(PRE_RELEASE_FOLDER_NAME).join("settings.json")));

        let support = Path::new("/Users/a").join("Library").join("Application Support");
        let mac = SettingsLocation::resolve_with(&env(&[]), OsFamily::MacOs, "/Users/a", "");
        assert_eq!(mac.file, support.join("SimpleGitDesktop").join("settings.json"));
        assert_eq!(mac.pre_release_import, Some(support.join(PRE_RELEASE_FOLDER_NAME).join("settings.json")));
        assert_eq!(mac.r32_import, None);

        let linux = SettingsLocation::resolve_with(&env(&[]), OsFamily::Linux, "/home/a", "");
        let config = Path::new("/home/a").join(".config");
        assert_eq!(linux.file, config.join("SimpleGitDesktop").join("settings.json"));
        assert_eq!(linux.pre_release_import, Some(config.join(PRE_RELEASE_FOLDER_NAME).join("settings.json")));
        assert_eq!(linux.r32_import, None);

        let xdg = SettingsLocation::resolve_with(&env(&[("XDG_CONFIG_HOME", "/xdg")]), OsFamily::Linux, "/home/a", "");
        assert_eq!(xdg.file, Path::new("/xdg").join("SimpleGitDesktop").join("settings.json"));
        assert_eq!(xdg.pre_release_import, Some(Path::new("/xdg").join(PRE_RELEASE_FOLDER_NAME).join("settings.json")));
        // A relative XDG folder is ignored.
        let relative =
            SettingsLocation::resolve_with(&env(&[("XDG_CONFIG_HOME", "rel")]), OsFamily::Linux, "/home/a", "");
        assert_eq!(relative.file, linux.file);
    }

    // C#: SettingsStoreTests.Override_variable_wins_without_import_and_must_be_fully_qualified.
    #[test]
    fn override_variable_wins_without_import_and_must_be_fully_qualified() {
        assert_eq!(SettingsLocation::OVERRIDE_VARIABLE, "SIMPLE_GIT_DESKTOP_SETTINGS_PATH");
        let root = TempDir::new().unwrap();
        let target = root.path().join("override.json");
        for os in OsFamily::ALL {
            let location = SettingsLocation::resolve_with(
                &env(&[(SettingsLocation::OVERRIDE_VARIABLE, target.to_str().unwrap())]),
                os,
                "/home/a",
                r"C:\local",
            );
            assert_eq!(location.file, target);
            assert_eq!(location.r32_import, None);
            assert_eq!(location.pre_release_import, None);
        }
        let relative = SettingsLocation::resolve_with(
            &env(&[(SettingsLocation::OVERRIDE_VARIABLE, "relative.json")]),
            OsFamily::Windows,
            "",
            r"C:\local",
        );
        assert_eq!(relative.file, Path::new(r"C:\local").join("SimpleGitDesktop").join("settings.json"));
    }
}
