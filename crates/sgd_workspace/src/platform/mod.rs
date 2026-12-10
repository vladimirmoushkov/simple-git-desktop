//! Platform contracts and facts. Port of the small types of `Platform/PlatformAdapters.cs` that the foundation needs
//! (`OsFamily`, `OsInfo`, `ThemePreference`, `IGitDiscovery`, `IFileWatcher`), plus `PackagedApp.cs` and
//! `GitRequirement.cs`. The other adapters (file picker, clipboard, shell launcher, ...) come with their workflows.
//!
//! Implementations of the traits live in `sgd_app`; nothing here knows which OS it runs on except `OsInfo::current`.

mod file_watcher;
mod git_requirement;
mod packaged_app;

pub use file_watcher::{ChangedCallback, FileWatcher, WatchHandle};
pub use git_requirement::GitRequirement;
pub use packaged_app::PackagedApp;

/// The OS family, for gesture text (Ctrl on Windows and Linux, Cmd on macOS) and per-OS wording.
/// C#: `OsFamily`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OsFamily {
    Windows,
    MacOs,
    Linux,
}

impl OsFamily {
    /// Every family, in the C# enum's order.
    pub const ALL: [OsFamily; 3] = [OsFamily::Windows, OsFamily::MacOs, OsFamily::Linux];
}

/// C#: `OsInfo`.
pub struct OsInfo;

impl OsInfo {
    /// The OS this process runs on (C#: `OsInfo.Current`).
    pub fn current() -> OsFamily {
        if cfg!(windows) {
            OsFamily::Windows
        } else if cfg!(target_os = "macos") {
            OsFamily::MacOs
        } else {
            OsFamily::Linux
        }
    }

    /// "Explorer", "Finder" or "the file manager", for menu text.
    pub fn file_manager_name(os: OsFamily) -> &'static str {
        match os {
            OsFamily::Windows => "Explorer",
            OsFamily::MacOs => "Finder",
            OsFamily::Linux => "the file manager",
        }
    }
}

/// The theme the user chose. C#: `ThemePreference`; the settings file stores its name ("System", "Light", "Dark").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    /// The name the settings file holds (C#: `ThemePreference.ToString()`).
    pub fn name(self) -> &'static str {
        match self {
            ThemePreference::System => "System",
            ThemePreference::Light => "Light",
            ThemePreference::Dark => "Dark",
        }
    }
}

/// Finds the Git executable (git.exe from Git for Windows, /usr/bin/git, Homebrew, ...). C#: `IGitDiscovery`.
pub trait GitDiscovery: Send + Sync {
    fn find_git(&self) -> Option<String>;
    fn candidates(&self) -> Vec<String>;
}

/// Discovery through Core's own search (`Git::find`: PATH, then the usual install folders). C#: the platforms'
/// `IGitDiscovery`, whose search Core already ports.
pub struct CoreGitDiscovery;

impl GitDiscovery for CoreGitDiscovery {
    fn find_git(&self) -> Option<String> {
        sgd_core::Git::find().ok().map(|git| git.executable.display().to_string())
    }

    fn candidates(&self) -> Vec<String> {
        self.find_git().into_iter().collect()
    }
}

impl std::fmt::Display for OsFamily {
    /// The C# enum's names: "Windows", "MacOS", "Linux" (they appear in registry error messages).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            OsFamily::Windows => "Windows",
            OsFamily::MacOs => "MacOS",
            OsFamily::Linux => "Linux",
        })
    }
}
