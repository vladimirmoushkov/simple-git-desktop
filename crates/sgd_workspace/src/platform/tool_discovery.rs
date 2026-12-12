//! Port of `Platform/ToolDiscovery.cs`.
//!
//! Finds Git, editors, SSH clients, Git Credential Manager and SSH agents per OS through a `SystemProbe`. Only fixed,
//! known locations and PATH are checked; nothing is started (macOS's `/usr/bin/git` is offered only when the
//! developer tools behind it exist, so discovery never triggers the command-line tools install prompt). Blocking file
//! checks: call off the UI thread.

use std::collections::HashSet;
use std::sync::Arc;

use super::{KnownFolder, MachineProbe, OsFamily, OsPaths, SystemProbe};

/// A detected program: what to show ("Visual Studio Code") and its path. C#: `DetectedTool`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedTool {
    pub name: String,
    pub path: String,
}

/// What the Settings dialog offers: the Git installations and editors found on this machine. C#: `ToolCatalog`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToolCatalog {
    pub git: Vec<String>,
    pub editors: Vec<DetectedTool>,
}

/// C#: `SshClientKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshClientKind {
    OpenSsh,
    Plink,
}

/// Where an SSH agent was found: the Windows OpenSSH service, PuTTY's Pageant, or `SSH_AUTH_SOCK`. C#: `AgentStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentStatus {
    pub available: bool,
    pub description: String,
}

impl AgentStatus {
    fn new(available: bool, description: impl Into<String>) -> Self {
        Self { available, description: description.into() }
    }
}

/// Git Credential Manager: found (with its path) or not, and how to describe that per OS. C#: `CredentialManagerStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialManagerStatus {
    pub path: Option<String>,
    pub description: String,
}

impl CredentialManagerStatus {
    pub fn available(&self) -> bool {
        self.path.is_some()
    }
}

const WINDOWS_EDITORS: [(&str, &str, Option<&str>); 8] = [
    ("Visual Studio Code", "Code.exe", Some("Microsoft VS Code")),
    ("Visual Studio Code Insiders", "Code - Insiders.exe", Some("Microsoft VS Code Insiders")),
    ("VSCodium", "VSCodium.exe", Some("VSCodium")),
    ("Cursor", "Cursor.exe", Some("cursor")),
    ("Zed", "Zed.exe", Some("Zed")),
    ("Sublime Text", "sublime_text.exe", Some("Sublime Text")),
    ("Notepad++", "notepad++.exe", Some("Notepad++")),
    ("Rider", "rider64.exe", None),
];

const MAC_EDITORS: [(&str, &str); 10] = [
    ("Visual Studio Code", "Visual Studio Code.app"),
    ("Visual Studio Code Insiders", "Visual Studio Code - Insiders.app"),
    ("VSCodium", "VSCodium.app"),
    ("Cursor", "Cursor.app"),
    ("Zed", "Zed.app"),
    ("Sublime Text", "Sublime Text.app"),
    ("Rider", "Rider.app"),
    ("BBEdit", "BBEdit.app"),
    ("Nova", "Nova.app"),
    ("TextMate", "TextMate.app"),
];

const UNIX_EDITORS: [(&str, &str); 12] = [
    ("Visual Studio Code", "code"),
    ("Visual Studio Code Insiders", "code-insiders"),
    ("VSCodium", "codium"),
    ("Cursor", "cursor"),
    ("Zed", "zed"),
    ("Sublime Text", "subl"),
    ("Rider", "rider"),
    ("Kate", "kate"),
    ("GNOME Text Editor", "gnome-text-editor"),
    ("gedit", "gedit"),
    ("Mousepad", "mousepad"),
    ("Geany", "geany"),
];

/// C#: `ToolDiscovery`.
#[derive(Clone)]
pub struct ToolDiscovery {
    probe: Arc<dyn SystemProbe>,
}

impl ToolDiscovery {
    pub fn new(probe: Arc<dyn SystemProbe>) -> Self {
        Self { probe }
    }

    /// Discovery on this machine (C#: `ToolDiscovery.Current`).
    pub fn current() -> Self {
        Self::new(Arc::new(MachineProbe))
    }

    pub fn probe(&self) -> &Arc<dyn SystemProbe> {
        &self.probe
    }

    fn os(&self) -> OsFamily {
        self.probe.os()
    }

    fn join(&self, parts: &[&str]) -> String {
        OsPaths::join(self.os(), parts)
    }

    pub fn discover(&self) -> ToolCatalog {
        ToolCatalog { git: self.git_candidates(), editors: self.editors() }
    }

    // ------------------------------------------------------------------ Git

    /// Existing Git executables, most likely first, without duplicates.
    pub fn git_candidates(&self) -> Vec<String> {
        self.existing(self.git_locations())
    }

    fn git_locations(&self) -> Vec<String> {
        let probe = &*self.probe;
        let mut locations = Vec::new();
        match self.os() {
            OsFamily::Windows => {
                for directory in OsPaths::path_directories(probe) {
                    locations.push(self.join(&[&directory, "git.exe"]));
                }
                for root in [probe.folder(KnownFolder::ProgramFiles), probe.folder(KnownFolder::ProgramFilesX86)] {
                    if !root.is_empty() {
                        locations.push(self.join(&[&root, "Git", "cmd", "git.exe"]));
                    }
                }
                let local = probe.folder(KnownFolder::LocalAppData);
                if !local.is_empty() {
                    locations.push(self.join(&[&local, "Programs", "Git", "cmd", "git.exe"]));
                }
                let home = probe.folder(KnownFolder::Home);
                if !home.is_empty() {
                    locations.push(self.join(&[&home, "scoop", "apps", "git", "current", "cmd", "git.exe"]));
                }
            }
            OsFamily::MacOs => {
                // /usr/bin/git is a shim that opens the "install command line developer tools" prompt when they are
                // missing; it counts only when the tools behind it exist.
                let developer_tools = self.mac_developer_git();
                for directory in OsPaths::path_directories(probe) {
                    if directory == "/usr/bin" && developer_tools.is_none() {
                        continue;
                    }
                    locations.push(self.join(&[&directory, "git"]));
                }
                locations.push("/opt/homebrew/bin/git".into());
                locations.push("/usr/local/bin/git".into());
                if let Some(tools) = developer_tools {
                    locations.push("/usr/bin/git".into());
                    locations.push(tools);
                }
            }
            OsFamily::Linux => {
                for directory in OsPaths::path_directories(probe) {
                    locations.push(self.join(&[&directory, "git"]));
                }
                for fixed in [
                    "/usr/bin/git",
                    "/usr/local/bin/git",
                    "/bin/git",
                    "/home/linuxbrew/.linuxbrew/bin/git",
                    "/snap/bin/git",
                ] {
                    locations.push(fixed.into());
                }
            }
        }
        locations
    }

    /// The Git of the Xcode command-line tools or of Xcode itself, when installed (macOS).
    pub fn mac_developer_git(&self) -> Option<String> {
        ["/Library/Developer/CommandLineTools/usr/bin/git", "/Applications/Xcode.app/Contents/Developer/usr/bin/git"]
            .into_iter()
            .find(|path| self.probe.file_exists(path))
            .map(str::to_string)
    }

    /// The Git for Windows installation folder for `…\Git\cmd\git.exe`, `…\Git\bin\git.exe` or
    /// `…\Git\mingw64\bin\git.exe`; `None` when the path is not inside one.
    pub fn git_for_windows_root(&self, git_path: Option<&str>) -> Option<String> {
        let os = self.os();
        let git_path = git_path?;
        if os != OsFamily::Windows || git_path.trim().is_empty() || !OsPaths::is_absolute(os, Some(git_path)) {
            return None;
        }
        let mut directory = OsPaths::parent(os, git_path);
        let mut depth = 0;
        while let Some(current) = directory {
            if depth >= 3 {
                break;
            }
            if self.probe.file_exists(&self.join(&[&current, "git-bash.exe"]))
                || self.probe.file_exists(&self.join(&[&current, "usr", "bin", "ssh.exe"]))
                    && self.probe.directory_exists(&self.join(&[&current, "cmd"]))
            {
                return Some(current);
            }
            directory = OsPaths::parent(os, &current);
            depth += 1;
        }
        None
    }

    // ------------------------------------------------------------------ editors

    /// Installed graphical editors, without duplicates (by path).
    pub fn editors(&self) -> Vec<DetectedTool> {
        let os = self.os();
        let probe = &*self.probe;
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        let mut add = |name: &str, path: String| {
            if seen.insert(OsPaths::key(os, &path))
                && (if path.ends_with(".app") { probe.directory_exists(&path) } else { probe.file_exists(&path) })
            {
                found.push(DetectedTool { name: name.to_string(), path });
            }
        };

        match os {
            OsFamily::Windows => {
                let path = OsPaths::path_directories(probe);
                for (name, file, _) in WINDOWS_EDITORS {
                    for directory in &path {
                        add(name, self.join(&[directory, file]));
                    }
                }
                let local = probe.folder(KnownFolder::LocalAppData);
                let roots: Vec<String> = [
                    if local.is_empty() { String::new() } else { self.join(&[&local, "Programs"]) },
                    probe.folder(KnownFolder::ProgramFiles),
                    probe.folder(KnownFolder::ProgramFilesX86),
                ]
                .into_iter()
                .filter(|root| !root.is_empty())
                .collect();
                for (name, file, folder) in WINDOWS_EDITORS {
                    if let Some(folder) = folder {
                        for root in &roots {
                            add(name, self.join(&[root, folder, file]));
                        }
                    }
                }
                if !local.is_empty() {
                    add("Rider", self.join(&[&local, "JetBrains", "Toolbox", "apps", "rider", "bin", "rider64.exe"]));
                }
                let program_files = probe.folder(KnownFolder::ProgramFiles);
                if !program_files.is_empty() {
                    for rider in probe.directories(&self.join(&[&program_files, "JetBrains"]), "JetBrains Rider*") {
                        add("Rider", self.join(&[&rider, "bin", "rider64.exe"]));
                    }
                }
            }
            OsFamily::MacOs => {
                let home = probe.folder(KnownFolder::Home);
                for (name, app) in MAC_EDITORS {
                    add(name, self.join(&["/Applications", app]));
                    if !home.is_empty() {
                        add(name, self.join(&[&home, "Applications", app]));
                    }
                }
            }
            OsFamily::Linux => {
                let mut directories = OsPaths::path_directories(probe);
                directories.extend(["/usr/bin".to_string(), "/usr/local/bin".to_string(), "/snap/bin".to_string()]);
                let user = probe.folder(KnownFolder::Home);
                if !user.is_empty() {
                    directories.push(self.join(&[&user, ".local", "bin"]));
                }
                let mut distinct = HashSet::new();
                directories.retain(|directory| distinct.insert(directory.clone()));
                for (name, command) in UNIX_EDITORS {
                    for directory in &directories {
                        add(name, self.join(&[directory, command]));
                    }
                }
            }
        }
        found
    }

    /// A display name for an editor path the user browsed to.
    pub fn editor_name(os: OsFamily, path: &str) -> String {
        let file = OsPaths::file_name(os, path);
        for (name, windows, _) in WINDOWS_EDITORS {
            if file.eq_ignore_ascii_case(windows) {
                return name.to_string();
            }
        }
        for (name, app) in MAC_EDITORS {
            if file.eq_ignore_ascii_case(app) {
                return name.to_string();
            }
        }
        for (name, command) in UNIX_EDITORS {
            if file == command {
                return name.to_string();
            }
        }
        // .NET's `Path.GetFileNameWithoutExtension`: everything before the last dot.
        match file.rfind('.') {
            Some(index) => file[..index].to_string(),
            None => file,
        }
    }

    // ------------------------------------------------------------------ SSH clients

    /// SSH clients for an authentication mode, preferred first (inconsistency 18 fixed: no made-up fallback folder).
    ///
    /// - Windows OpenSSH: `System32\OpenSSH\ssh.exe` (it talks to the Windows agent service), then the
    ///   `usr\bin\ssh.exe` bundled with the selected Git for Windows (only when `git_path` is inside a Git for Windows
    ///   installation), then PATH.
    /// - Windows Plink: PuTTY-CAC, then PuTTY, under Program Files and Program Files (x86), then PATH.
    /// - macOS: `/usr/bin/ssh`, Homebrew, then PATH. Linux: `/usr/bin/ssh`, `/usr/local/bin/ssh`, then PATH.
    ///
    /// Plink is Windows-only: elsewhere the list is empty.
    pub fn ssh_clients(&self, kind: SshClientKind, git_path: Option<&str>) -> Vec<String> {
        let os = self.os();
        let probe = &*self.probe;
        let on_path = |file: &str| -> Vec<String> {
            OsPaths::path_directories(probe).iter().map(|directory| self.join(&[directory, file])).collect()
        };
        let locations: Vec<String> = match (os, kind) {
            (OsFamily::Windows, SshClientKind::Plink) => {
                let mut program: Vec<String> =
                    [probe.folder(KnownFolder::ProgramFiles), probe.folder(KnownFolder::ProgramFilesX86)]
                        .iter()
                        .filter(|root| !root.is_empty())
                        .flat_map(|root| {
                            [self.join(&[root, "PuTTY-CAC", "plink.exe"]), self.join(&[root, "PuTTY", "plink.exe"])]
                        })
                        .collect();
                program.sort_by_key(|path| if path.to_lowercase().contains("putty-cac") { 0 } else { 1 });
                program.into_iter().chain(on_path("plink.exe")).collect()
            }
            (OsFamily::Windows, SshClientKind::OpenSsh) => {
                let system = probe.folder(KnownFolder::System);
                let mut found = Vec::new();
                if !system.is_empty() {
                    found.push(self.join(&[&system, "OpenSSH", "ssh.exe"]));
                }
                if let Some(root) = self.git_for_windows_root(git_path) {
                    found.push(self.join(&[&root, "usr", "bin", "ssh.exe"]));
                }
                found.into_iter().chain(on_path("ssh.exe")).collect()
            }
            (OsFamily::MacOs, SshClientKind::OpenSsh) => {
                ["/usr/bin/ssh", "/opt/homebrew/bin/ssh", "/usr/local/bin/ssh"]
                    .into_iter()
                    .map(str::to_string)
                    .chain(on_path("ssh"))
                    .collect()
            }
            (OsFamily::Linux, SshClientKind::OpenSsh) => {
                ["/usr/bin/ssh", "/usr/local/bin/ssh"].into_iter().map(str::to_string).chain(on_path("ssh")).collect()
            }
            _ => return Vec::new(),
        };
        self.existing(locations)
    }

    // ------------------------------------------------------------------ Git Credential Manager

    /// Git Credential Manager: on Windows the copy bundled with Git for Windows (`mingw64\bin`, or
    /// `mingw64\libexec\git-core` in older releases) or a standalone install; on macOS the installer's
    /// `/usr/local/share/gcm-core` or Homebrew; on Linux PATH, `/usr/local/bin` or the .NET tool.
    pub fn credential_manager(&self, git_path: Option<&str>) -> CredentialManagerStatus {
        let found = self.existing(self.credential_manager_locations(git_path)).into_iter().next();
        if let Some(path) = found {
            let description = format!("Git Credential Manager · {path}");
            return CredentialManagerStatus { path: Some(path), description };
        }
        let description = match self.os() {
            OsFamily::Windows => {
                "Git Credential Manager was not found. It is included with Git for Windows; reinstall Git with it selected."
            }
            OsFamily::MacOs => {
                "Git Credential Manager was not found. Install it with \"brew install --cask git-credential-manager\"."
            }
            OsFamily::Linux => {
                "Git Credential Manager was not found. Install git-credential-manager from your distribution or from its GitHub releases."
            }
        };
        CredentialManagerStatus { path: None, description: description.to_string() }
    }

    fn credential_manager_locations(&self, git_path: Option<&str>) -> Vec<String> {
        let probe = &*self.probe;
        let mut locations = Vec::new();
        match self.os() {
            OsFamily::Windows => {
                if let Some(root) = self.git_for_windows_root(git_path) {
                    for mingw in ["mingw64", "clangarm64", "ucrt64", "mingw32"] {
                        locations.push(self.join(&[&root, mingw, "bin", "git-credential-manager.exe"]));
                        locations.push(self.join(&[&root, mingw, "libexec", "git-core", "git-credential-manager.exe"]));
                    }
                }
                for programs in [probe.folder(KnownFolder::ProgramFilesX86), probe.folder(KnownFolder::ProgramFiles)] {
                    if !programs.is_empty() {
                        locations.push(self.join(&[&programs, "Git Credential Manager", "git-credential-manager.exe"]));
                    }
                }
                let local = probe.folder(KnownFolder::LocalAppData);
                if !local.is_empty() {
                    locations.push(self.join(&[
                        &local,
                        "Programs",
                        "Git Credential Manager",
                        "git-credential-manager.exe",
                    ]));
                }
                for directory in OsPaths::path_directories(probe) {
                    locations.push(self.join(&[&directory, "git-credential-manager.exe"]));
                }
            }
            OsFamily::MacOs => {
                for directory in OsPaths::path_directories(probe) {
                    locations.push(self.join(&[&directory, "git-credential-manager"]));
                }
                for fixed in [
                    "/usr/local/bin/git-credential-manager",
                    "/opt/homebrew/bin/git-credential-manager",
                    "/usr/local/share/gcm-core/git-credential-manager",
                ] {
                    locations.push(fixed.into());
                }
            }
            OsFamily::Linux => {
                for directory in OsPaths::path_directories(probe) {
                    locations.push(self.join(&[&directory, "git-credential-manager"]));
                }
                for fixed in [
                    "/usr/local/bin/git-credential-manager",
                    "/usr/bin/git-credential-manager",
                    "/usr/local/share/gcm-core/git-credential-manager",
                ] {
                    locations.push(fixed.into());
                }
                let home = probe.folder(KnownFolder::Home);
                if !home.is_empty() {
                    locations.push(self.join(&[&home, ".dotnet", "tools", "git-credential-manager"]));
                }
            }
        }
        locations
    }

    // ------------------------------------------------------------------ agents

    /// The agent an OpenSSH client would use: on Windows the "OpenSSH Authentication Agent" service (its pipe
    /// `openssh-ssh-agent`); elsewhere `SSH_AUTH_SOCK`.
    pub fn open_ssh_agent(&self) -> AgentStatus {
        let os = self.os();
        if os == OsFamily::Windows {
            return if self.probe.named_pipes().iter().any(|pipe| pipe.eq_ignore_ascii_case("openssh-ssh-agent")) {
                AgentStatus::new(true, "The Windows OpenSSH Authentication Agent service is running.")
            } else {
                AgentStatus::new(
                    false,
                    "The Windows OpenSSH Authentication Agent service is not running. Start it in Services, or use a key file.",
                )
            };
        }
        let socket = self.probe.environment("SSH_AUTH_SOCK").unwrap_or_default();
        if socket.trim().is_empty() {
            return AgentStatus::new(
                false,
                if os == OsFamily::MacOs {
                    "SSH_AUTH_SOCK is not set, so no SSH agent is available to this app."
                } else {
                    "SSH_AUTH_SOCK is not set. Start ssh-agent (or your desktop's key agent) before starting this app."
                },
            );
        }
        if self.probe.file_exists(&socket) {
            AgentStatus::new(true, format!("SSH agent at {socket}"))
        } else {
            AgentStatus::new(false, format!("SSH_AUTH_SOCK points to {socket}, which does not exist."))
        }
    }

    /// PuTTY's Pageant (Windows): it listens on a pipe named `pageant.<user>.<hash>`.
    pub fn pageant(&self) -> AgentStatus {
        if self.os() != OsFamily::Windows {
            return AgentStatus::new(false, "PuTTY Pageant is available on Windows only.");
        }
        if self.probe.named_pipes().iter().any(|pipe| pipe.to_lowercase().starts_with("pageant.")) {
            AgentStatus::new(true, "Pageant is running.")
        } else {
            AgentStatus::new(
                false,
                "Pageant is not running. Start Pageant (or PuTTY-CAC's Pageant for a YubiKey) and load your key.",
            )
        }
    }

    // ------------------------------------------------------------------ helpers

    /// The candidates that exist, each file once: a path that resolves to a file already listed (merged /usr: /bin/git
    /// and /usr/bin/git) is dropped, so the first path found (PATH order first) is the one shown.
    fn existing(&self, candidates: impl IntoIterator<Item = String>) -> Vec<String> {
        let os = self.os();
        let mut seen = HashSet::new();
        let mut files = HashSet::new();
        let mut result = Vec::new();
        for candidate in candidates {
            if seen.insert(OsPaths::key(os, &candidate))
                && self.probe.file_exists(&candidate)
                && files.insert(OsPaths::key(os, &self.probe.real_path(&candidate)))
            {
                result.push(candidate);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::fake_probe::FakeProbe;

    fn discovery(probe: FakeProbe) -> ToolDiscovery {
        ToolDiscovery::new(Arc::new(probe))
    }

    fn names(editors: &[DetectedTool]) -> Vec<&str> {
        editors.iter().map(|editor| editor.name.as_str()).collect()
    }

    // ------------------------------------------------------------------ Git

    // C#: Windows_git_comes_from_path_then_git_for_windows_locations
    #[test]
    fn windows_git_comes_from_path_then_git_for_windows_locations() {
        let probe = FakeProbe::new(OsFamily::Windows)
            .with_files([
                r"C:\Program Files\Git\cmd\git.exe",
                r"C:\Users\alex\AppData\Local\Programs\Git\cmd\git.exe",
                r"D:\tools\git.exe",
                r"C:\Users\alex\scoop\apps\git\current\cmd\git.exe",
            ])
            .with_env("PATH", r"D:\tools;relative\bin;C:\Program Files\Git\cmd");
        assert_eq!(
            discovery(probe).git_candidates(),
            [
                r"D:\tools\git.exe",
                r"C:\Program Files\Git\cmd\git.exe",
                r"C:\Users\alex\AppData\Local\Programs\Git\cmd\git.exe",
                r"C:\Users\alex\scoop\apps\git\current\cmd\git.exe",
            ]
        );
    }

    // C#: Mac_skips_the_usr_bin_shim_without_developer_tools_and_prefers_homebrew
    #[test]
    fn mac_skips_the_usr_bin_shim_without_developer_tools_and_prefers_homebrew() {
        // Without the command-line tools, /usr/bin/git would open the install prompt: it is never offered.
        let bare = FakeProbe::new(OsFamily::MacOs)
            .with_files(["/usr/bin/git", "/opt/homebrew/bin/git", "/usr/local/bin/git"])
            .with_env("PATH", "/usr/bin:/bin:/usr/sbin");
        assert_eq!(discovery(bare).git_candidates(), ["/opt/homebrew/bin/git", "/usr/local/bin/git"]);

        let tools = FakeProbe::new(OsFamily::MacOs)
            .with_files(["/usr/bin/git", "/Library/Developer/CommandLineTools/usr/bin/git"])
            .with_env("PATH", "/usr/bin:/bin");
        assert_eq!(
            discovery(tools).git_candidates(),
            ["/usr/bin/git", "/Library/Developer/CommandLineTools/usr/bin/git"]
        );

        let xcode = FakeProbe::new(OsFamily::MacOs)
            .with_files(["/usr/bin/git", "/Applications/Xcode.app/Contents/Developer/usr/bin/git"]);
        assert_eq!(discovery(xcode).git_candidates()[0], "/usr/bin/git");
    }

    // C#: A_git_reached_through_a_linked_folder_is_listed_once_under_the_first_path_found
    #[test]
    fn a_git_reached_through_a_linked_folder_is_listed_once_under_the_first_path_found() {
        // Merged /usr (Ubuntu 24.04): /bin is a link to /usr/bin, so /bin/git and /usr/bin/git are one file (QA Linux D8).
        let probe = FakeProbe::new(OsFamily::Linux)
            .with_files(["/usr/bin/git", "/bin/git"])
            .with_env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .with_link("/bin", "/usr/bin");
        assert_eq!(discovery(probe.clone()).git_candidates(), ["/usr/bin/git"]);
        let reversed = probe.with_env("PATH", "/bin:/usr/bin");
        assert_eq!(discovery(reversed).git_candidates(), ["/bin/git"]);
    }

    // C#: The_real_path_resolves_a_linked_folder (this machine's probe; skipped without the symbolic-link privilege).
    #[test]
    fn the_real_path_resolves_a_linked_folder() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("usr").join("bin");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("git"), "").unwrap();
        let link = root.path().join("bin");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(std::path::Path::new("usr").join("bin"), &link).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&target, &link).is_ok();
        if !linked {
            return; // Windows without the symbolic-link privilege: covered by the simulated probe above.
        }
        let probe = MachineProbe;
        let through_link = probe.real_path(&link.join("git").to_string_lossy());
        let direct = probe.real_path(&target.join("git").to_string_lossy());
        assert_eq!(through_link, direct);
        assert!(probe.file_exists(&direct));
    }

    // C#: Linux_git_comes_from_path_then_distribution_paths
    #[test]
    fn linux_git_comes_from_path_then_distribution_paths() {
        let probe = FakeProbe::new(OsFamily::Linux)
            .with_files(["/usr/bin/git", "/home/linuxbrew/.linuxbrew/bin/git", "/opt/git/bin/git"])
            .with_env("PATH", "/opt/git/bin:/usr/bin");
        assert_eq!(
            discovery(probe).git_candidates(),
            ["/opt/git/bin/git", "/usr/bin/git", "/home/linuxbrew/.linuxbrew/bin/git"]
        );
        assert!(discovery(FakeProbe::new(OsFamily::Linux)).git_candidates().is_empty());
    }

    // C#: Git_for_windows_root_is_found_from_cmd_bin_or_mingw
    #[test]
    fn git_for_windows_root_is_found_from_cmd_bin_or_mingw() {
        let probe = FakeProbe::new(OsFamily::Windows)
            .with_files([r"C:\Program Files\Git\git-bash.exe", r"C:\Program Files\Git\cmd\git.exe"]);
        let discovery = discovery(probe);
        assert_eq!(
            discovery.git_for_windows_root(Some(r"C:\Program Files\Git\cmd\git.exe")).as_deref(),
            Some(r"C:\Program Files\Git")
        );
        assert_eq!(
            discovery.git_for_windows_root(Some(r"C:\Program Files\Git\mingw64\bin\git.exe")).as_deref(),
            Some(r"C:\Program Files\Git")
        );
        assert_eq!(discovery.git_for_windows_root(Some(r"D:\tools\git.exe")), None);
        assert_eq!(discovery.git_for_windows_root(None), None);
    }

    // ------------------------------------------------------------------ editors

    // C#: Windows_editors_include_path_user_installs_program_files_and_rider
    #[test]
    fn windows_editors_include_path_user_installs_program_files_and_rider() {
        let probe = FakeProbe::new(OsFamily::Windows)
            .with_files([
                r"C:\Users\alex\AppData\Local\Programs\Microsoft VS Code\Code.exe",
                r"C:\Program Files\Sublime Text\sublime_text.exe",
                r"C:\Program Files\JetBrains\JetBrains Rider 2025.3\bin\rider64.exe",
                r"D:\bin\Cursor.exe",
            ])
            .with_env("PATH", r"D:\bin");
        let editors = discovery(probe).editors();
        assert_eq!(names(&editors), ["Cursor", "Visual Studio Code", "Sublime Text", "Rider"]);
        assert_eq!(editors.last().unwrap().path, r"C:\Program Files\JetBrains\JetBrains Rider 2025.3\bin\rider64.exe");
    }

    // C#: Mac_editors_are_app_bundles_and_linux_editors_are_commands
    #[test]
    fn mac_editors_are_app_bundles_and_linux_editors_are_commands() {
        let mac = FakeProbe::new(OsFamily::MacOs)
            .with_directories(["/Applications/Visual Studio Code.app", "/Users/alex/Applications/Zed.app"]);
        let paths: Vec<String> = discovery(mac).editors().into_iter().map(|editor| editor.path).collect();
        assert_eq!(paths, ["/Applications/Visual Studio Code.app", "/Users/alex/Applications/Zed.app"]);

        let linux = FakeProbe::new(OsFamily::Linux)
            .with_files(["/usr/bin/code", "/snap/bin/subl", "/home/alex/.local/bin/zed", "/usr/bin/gedit"])
            .with_env("PATH", "/usr/bin");
        assert_eq!(names(&discovery(linux).editors()), ["Visual Studio Code", "Zed", "Sublime Text", "gedit"]);
        assert_eq!(ToolDiscovery::editor_name(OsFamily::Linux, "/usr/bin/code"), "Visual Studio Code");
        assert_eq!(ToolDiscovery::editor_name(OsFamily::Windows, r"C:\x\rider64.exe"), "Rider");
        assert_eq!(ToolDiscovery::editor_name(OsFamily::Windows, r"C:\x\mytool.exe"), "mytool");
    }

    // ------------------------------------------------------------------ SSH clients (inconsistency 18)

    // C#: Windows_openssh_prefers_system32_then_the_selected_git_bundle_then_path
    #[test]
    fn windows_openssh_prefers_system32_then_the_selected_git_bundle_then_path() {
        let probe = FakeProbe::new(OsFamily::Windows)
            .with_files([
                r"C:\Windows\System32\OpenSSH\ssh.exe",
                r"C:\Program Files\Git\git-bash.exe",
                r"C:\Program Files\Git\usr\bin\ssh.exe",
                r"D:\bin\ssh.exe",
            ])
            .with_env("PATH", r"D:\bin");
        assert_eq!(
            discovery(probe).ssh_clients(SshClientKind::OpenSsh, Some(r"C:\Program Files\Git\cmd\git.exe")),
            [r"C:\Windows\System32\OpenSSH\ssh.exe", r"C:\Program Files\Git\usr\bin\ssh.exe", r"D:\bin\ssh.exe"]
        );
    }

    // C#: Windows_openssh_without_a_git_path_never_guesses_program_files_usr_bin
    #[test]
    fn windows_openssh_without_a_git_path_never_guesses_program_files_usr_bin() {
        // R32 fell back to "%ProgramFiles%\usr\bin\ssh.exe" when no Git path was known.
        let probe = FakeProbe::new(OsFamily::Windows)
            .with_files([r"C:\Program Files\usr\bin\ssh.exe", r"C:\Program Files\Git\usr\bin\ssh.exe"]);
        let discovery = discovery(probe);
        assert!(discovery.ssh_clients(SshClientKind::OpenSsh, None).is_empty());
        assert!(discovery.ssh_clients(SshClientKind::OpenSsh, Some(r"D:\portable\git.exe")).is_empty());
    }

    // C#: Plink_prefers_putty_cac_and_is_windows_only
    #[test]
    fn plink_prefers_putty_cac_and_is_windows_only() {
        let probe = FakeProbe::new(OsFamily::Windows)
            .with_files([
                r"C:\Program Files\PuTTY\plink.exe",
                r"C:\Program Files (x86)\PuTTY-CAC\plink.exe",
                r"D:\bin\plink.exe",
            ])
            .with_env("PATH", r"D:\bin");
        assert_eq!(
            discovery(probe).ssh_clients(SshClientKind::Plink, None),
            [r"C:\Program Files (x86)\PuTTY-CAC\plink.exe", r"C:\Program Files\PuTTY\plink.exe", r"D:\bin\plink.exe"]
        );
        let linux = discovery(FakeProbe::new(OsFamily::Linux).with_files(["/usr/bin/plink"]));
        assert!(linux.ssh_clients(SshClientKind::Plink, None).is_empty());
    }

    // C#: Unix_openssh_clients
    #[test]
    fn unix_openssh_clients() {
        let mac = FakeProbe::new(OsFamily::MacOs).with_files(["/usr/bin/ssh", "/opt/homebrew/bin/ssh"]);
        assert_eq!(discovery(mac).ssh_clients(SshClientKind::OpenSsh, None), ["/usr/bin/ssh", "/opt/homebrew/bin/ssh"]);
        let linux = FakeProbe::new(OsFamily::Linux)
            .with_files(["/usr/local/bin/ssh", "/opt/ssh/bin/ssh"])
            .with_env("PATH", "/opt/ssh/bin");
        assert_eq!(
            discovery(linux).ssh_clients(SshClientKind::OpenSsh, None),
            ["/usr/local/bin/ssh", "/opt/ssh/bin/ssh"]
        );
    }

    // ------------------------------------------------------------------ GCM and agents

    // C#: Credential_manager_is_detected_per_os_and_reported_when_missing
    #[test]
    fn credential_manager_is_detected_per_os_and_reported_when_missing() {
        let windows = FakeProbe::new(OsFamily::Windows).with_files([
            r"C:\Program Files\Git\git-bash.exe",
            r"C:\Program Files\Git\mingw64\bin\git-credential-manager.exe",
        ]);
        let found = discovery(windows).credential_manager(Some(r"C:\Program Files\Git\cmd\git.exe"));
        assert!(found.available());
        assert_eq!(found.path.as_deref(), Some(r"C:\Program Files\Git\mingw64\bin\git-credential-manager.exe"));
        let missing = discovery(FakeProbe::new(OsFamily::Windows)).credential_manager(None);
        assert!(!missing.available());
        assert!(missing.description.contains("included with Git for Windows"));

        let mac = FakeProbe::new(OsFamily::MacOs).with_files(["/usr/local/share/gcm-core/git-credential-manager"]);
        assert_eq!(
            discovery(mac).credential_manager(None).path.as_deref(),
            Some("/usr/local/share/gcm-core/git-credential-manager")
        );
        assert!(
            discovery(FakeProbe::new(OsFamily::MacOs)).credential_manager(None).description.contains("brew install")
        );

        let linux = FakeProbe::new(OsFamily::Linux).with_files(["/home/alex/.dotnet/tools/git-credential-manager"]);
        assert_eq!(
            discovery(linux).credential_manager(None).path.as_deref(),
            Some("/home/alex/.dotnet/tools/git-credential-manager")
        );
    }

    // C#: Agents_windows_service_pageant_and_ssh_auth_sock
    #[test]
    fn agents_windows_service_pageant_and_ssh_auth_sock() {
        let windows =
            discovery(FakeProbe::new(OsFamily::Windows).with_pipes(["openssh-ssh-agent", "pageant.alex.abc123"]));
        assert!(windows.open_ssh_agent().available);
        assert!(windows.pageant().available);
        let stopped = discovery(FakeProbe::new(OsFamily::Windows).with_pipes(["other"]));
        assert!(!stopped.open_ssh_agent().available);
        assert!(stopped.open_ssh_agent().description.contains("not running"));
        assert!(!stopped.pageant().available);

        let linux = discovery(
            FakeProbe::new(OsFamily::Linux)
                .with_files(["/run/user/1000/keyring/ssh"])
                .with_env("SSH_AUTH_SOCK", "/run/user/1000/keyring/ssh"),
        );
        assert!(linux.open_ssh_agent().available);
        assert!(linux.open_ssh_agent().description.contains("/run/user/1000/keyring/ssh"));
        assert!(!discovery(FakeProbe::new(OsFamily::MacOs)).open_ssh_agent().available);
        let stale = discovery(FakeProbe::new(OsFamily::Linux).with_env("SSH_AUTH_SOCK", "/tmp/gone"));
        assert!(stale.open_ssh_agent().description.contains("does not exist"));
        assert!(!linux.pageant().available);
    }
}
