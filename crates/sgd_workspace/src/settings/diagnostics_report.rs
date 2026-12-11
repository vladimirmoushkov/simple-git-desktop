//! Port of `Settings/DiagnosticsReport.cs`: "Copy diagnostics", plain text for a bug report.
//!
//! The user's home folder in a path becomes `~`, and a folder named like the user elsewhere becomes `<user>`;
//! repository paths, remote URLs, branch names, identities and emails are never part of the facts.
//!
//! Deviations: `Runtime` names the Rust build (C#: the .NET framework description); `os_version` is handed in (the
//! standard library has no OS version; `read_os_version` finds it with the OS's own tool, best effort);
//! architecture names follow the C# ones ("x64", "arm64"). `format` is pure and what the tests cover.

use std::fmt::Write as _;

use crate::platform::{OsFamily, OsInfo, ThemePreference};

use super::ReleaseVersion;
use super::app_settings::file_name;

/// Facts about the open repository for a bug report: counts and switches, never names, paths, remote URLs, branches
/// or identities. `None` was not known cheaply. C#: `RepositoryDiagnostics`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryDiagnostics {
    pub bare: bool,
    pub worktrees: Option<usize>,
    pub submodules: Option<usize>,
    pub remotes: Option<usize>,
    pub file_monitor: Option<String>,
    pub untracked_cache: Option<String>,
    pub operation: Option<String>,
}

/// What "Copy diagnostics" reports. Paths are hidden by `DiagnosticsReport::format`, not here. C#: `DiagnosticsFacts`.
#[derive(Debug, Clone, PartialEq)]
pub struct DiagnosticsFacts {
    pub app_version: String,
    pub edition: String,
    pub operating_system: String,
    pub runtime: String,
    pub process_architecture: String,
    pub os_architecture: String,
    pub git_version: Option<String>,
    pub git_path: Option<String>,
    pub git_chosen_in_settings: bool,
    pub ui_scale: f64,
    pub theme: ThemePreference,
    pub is_dark: bool,
    pub repository_open: bool,
    pub repository: Option<RepositoryDiagnostics>,
}

/// The facts of this process that need no reads. C#: the tuple `Process` returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessFacts {
    pub version: String,
    pub edition: String,
    pub os: String,
    pub runtime: String,
    pub process: String,
    pub os_architecture: String,
}

/// C#: `DiagnosticsReport`.
pub struct DiagnosticsReport;

impl DiagnosticsReport {
    /// The text: one fact per line, the repository's indented under "Repository".
    pub fn format(facts: &DiagnosticsFacts, home: Option<&str>, user_name: Option<&str>) -> String {
        let mut text = String::new();
        fn line(text: &mut String, label: &str, value: Option<&str>, indent: usize) {
            let _ = writeln!(text, "{}{label}: {}", " ".repeat(indent), value.unwrap_or("unknown"));
        }

        let _ = writeln!(text, "Simple Git Desktop {}", facts.app_version);
        line(&mut text, "Edition", Some(&facts.edition), 0);
        line(&mut text, "OS", Some(&facts.operating_system), 0);
        line(&mut text, "Runtime", Some(&facts.runtime), 0);
        let architecture = if facts.process_architecture == facts.os_architecture {
            facts.process_architecture.clone()
        } else {
            format!("{} (OS {})", facts.process_architecture, facts.os_architecture)
        };
        line(&mut text, "Architecture", Some(&architecture), 0);
        let git = facts.git_version.as_deref().or(if facts.git_path.is_none() { Some("not found") } else { None });
        line(&mut text, "Git", git, 0);
        if let Some(git_path) = &facts.git_path {
            let how = if facts.git_chosen_in_settings { "chosen in Settings" } else { "found automatically" };
            line(
                &mut text,
                "Git path",
                Some(&format!("{} ({how})", Self::hide_personal(git_path, home, user_name))),
                0,
            );
        }
        line(&mut text, "UI scale", Some(&format!("{} %", (facts.ui_scale * 100.0).round_ties_even() as i64)), 0);
        let chosen = match facts.theme {
            ThemePreference::Light => "Light chosen",
            ThemePreference::Dark => "Dark chosen",
            ThemePreference::System => "follows the system",
        };
        line(&mut text, "Theme", Some(&format!("{} ({chosen})", if facts.is_dark { "dark" } else { "light" })), 0);
        if !facts.repository_open {
            line(&mut text, "Repository", Some("none open"), 0);
        } else {
            let bare = facts.repository.as_ref().is_some_and(|repository| repository.bare);
            line(&mut text, "Repository", Some(if bare { "open (bare)" } else { "open" }), 0);
            if let Some(repository) = &facts.repository {
                let count = |count: Option<usize>| count.map(|count| count.to_string());
                line(&mut text, "Worktrees", count(repository.worktrees).as_deref(), 2);
                line(&mut text, "Submodules (initialized)", count(repository.submodules).as_deref(), 2);
                line(&mut text, "Remotes", count(repository.remotes).as_deref(), 2);
                if !repository.bare {
                    line(&mut text, "core.fsmonitor", repository.file_monitor.as_deref(), 2);
                    line(&mut text, "core.untrackedCache", repository.untracked_cache.as_deref(), 2);
                }
                if let Some(operation) = repository.operation.as_deref().filter(|operation| !operation.is_empty()) {
                    line(&mut text, "In progress", Some(operation), 2);
                }
            }
        }
        Self::scrub(&text, home, user_name)
    }

    /// `path` with the home folder as `~` and any folder named `user_name` as `<user>`, as is a folder named like
    /// the home folder (letter case ignored except on Linux).
    pub fn hide_personal(path: &str, home: Option<&str>, user_name: Option<&str>) -> String {
        Self::scrub(path, home, user_name)
    }

    fn scrub(text: &str, home: Option<&str>, user_name: Option<&str>) -> String {
        let case_sensitive = OsInfo::current() == OsFamily::Linux;
        let mut text = text.to_string();
        let home = home.unwrap_or("");
        let root = trim_ending_separator(home);
        if root.chars().count() > 1 {
            // Both separators: Git and settings may write either on Windows.
            let mut variants = vec![root.to_string()];
            for variant in [root.replace('\\', "/"), root.replace('/', "\\")] {
                if !variants.contains(&variant) {
                    variants.push(variant);
                }
            }
            for variant in variants {
                text = replace_folder(&text, &variant, "~", case_sensitive);
            }
        }
        // The user name, and the home folder's own name (they can differ), as whole folder names anywhere else.
        let mut names: Vec<String> = Vec::new();
        for name in [user_name.unwrap_or(""), file_name_of(trim_ending_separator(home))] {
            if !name.is_empty() && !names.iter().any(|known| equal_ignoring_case(known, name)) {
                names.push(name.to_string());
            }
        }
        names.sort_by_key(|name| std::cmp::Reverse(name.chars().count()));
        for name in names {
            text = replace_segment(&text, &name, "<user>", case_sensitive);
        }
        text
    }

    // ------------------------------------------------------------------ facts about this process and system

    /// The edition: the Microsoft Store package, the Windows MSI or zip, macOS, Linux; "development build" when the
    /// executable has the development name (`SimpleGit.Desktop`; packages name it `SimpleGitDesktop`).
    pub fn edition(os: OsFamily, packaged: bool, process_name: Option<&str>) -> String {
        let edition = match os {
            OsFamily::Windows if packaged => "Microsoft Store package",
            OsFamily::Windows => "Windows MSI or zip",
            OsFamily::MacOs => "macOS",
            OsFamily::Linux => "Linux",
        };
        if process_name.is_some_and(|name| name.eq_ignore_ascii_case("SimpleGit.Desktop")) {
            format!("{edition}, development build")
        } else {
            edition.to_string()
        }
    }

    /// This executable's name without its extension (`SimpleGitDesktop` in packages), or `None`.
    pub fn process_name() -> Option<String> {
        let path = std::env::current_exe().ok()?;
        path.file_stem().map(|name| name.to_string_lossy().into_owned())
    }

    /// "Windows 11 (10.0.26100)", "macOS 15.2.0", "Ubuntu 24.04.1 LTS (Linux 6.8.0)". `version` is the OS version
    /// as text ("10.0.26100"); `linux_pretty_name` is PRETTY_NAME from /etc/os-release.
    pub fn operating_system_name(os: OsFamily, version: &str, linux_pretty_name: Option<&str>) -> String {
        match os {
            OsFamily::Windows => {
                let build = version.split('.').nth(2).and_then(|part| part.parse::<u32>().ok()).unwrap_or(0);
                format!("Windows {} ({version})", if build >= 22000 { "11" } else { "10" })
            }
            OsFamily::MacOs => format!("macOS {version}"),
            OsFamily::Linux => match linux_pretty_name {
                Some(name) => format!("{name} (Linux {version})"),
                None => format!("Linux {version}"),
            },
        }
    }

    /// PRETTY_NAME from /etc/os-release ("Ubuntu 24.04.1 LTS"), or `None`. Blocking file read.
    pub fn linux_pretty_name() -> Option<String> {
        let text = std::fs::read_to_string("/etc/os-release").ok()?;
        text.lines().find_map(|line| {
            let value = line.strip_prefix("PRETTY_NAME=")?.trim().trim_matches('"');
            (!value.is_empty() && value.chars().count() < 100).then(|| value.to_string())
        })
    }

    /// The OS version as text, from the OS's own tool (best effort, blocking: call off the UI thread); "unknown"
    /// when it cannot be read. Windows: "10.0.26100" from `ver`; macOS: `sw_vers -productVersion`; Linux:
    /// `uname -r`'s numbers.
    pub fn read_os_version() -> String {
        use std::process::Command;
        let output = |program: &str, args: &[&str]| {
            let mut command = Command::new(program);
            command.args(args);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            command
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        };
        let text = match OsInfo::current() {
            OsFamily::Windows => output("cmd", &["/c", "ver"]).and_then(|text| {
                let start = text.find("Version ")? + "Version ".len();
                let version: String = text[start..].chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
                Some(version.split('.').take(3).collect::<Vec<_>>().join("."))
            }),
            OsFamily::MacOs => output("sw_vers", &["-productVersion"]).map(|text| text.trim().to_string()),
            OsFamily::Linux => output("uname", &["-r"])
                .map(|text| text.trim().chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect::<String>()),
        };
        text.filter(|text| !text.is_empty()).unwrap_or_else(|| "unknown".to_string())
    }

    /// The facts of this process that need no reads: version, edition, OS, runtime and architecture. C#: `Process`.
    pub fn process(packaged: bool, running: Option<&ReleaseVersion>, os_version: &str) -> ProcessFacts {
        let os = OsInfo::current();
        let pretty = if os == OsFamily::Linux { Self::linux_pretty_name() } else { None };
        let architecture = match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            "x86" => "x86",
            other => other,
        }
        .to_string();
        ProcessFacts {
            version: running.map_or_else(|| "unknown".to_string(), ToString::to_string),
            edition: Self::edition(os, packaged, Self::process_name().as_deref()),
            os: Self::operating_system_name(os, os_version, pretty.as_deref()),
            runtime: "Rust".to_string(),
            process: architecture.clone(),
            os_architecture: architecture,
        }
    }
}

/// `Path.TrimEndingDirectorySeparator`: one trailing separator goes, unless the path is a root.
fn trim_ending_separator(path: &str) -> &str {
    let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    let Some(trimmed) = path.strip_suffix(separators) else { return path };
    let bytes = trimmed.as_bytes();
    let drive_root = cfg!(windows) && bytes.len() == 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic();
    if trimmed.is_empty() || drive_root { path } else { trimmed }
}

/// `Path.GetFileName` of a text.
fn file_name_of(path: &str) -> &str {
    file_name(path)
}

fn fold(c: char) -> char {
    c.to_uppercase().next().unwrap_or(c)
}

fn equal_ignoring_case(left: &str, right: &str) -> bool {
    left.chars().map(fold).eq(right.chars().map(fold))
}

fn matches_at(text: &[char], at: usize, needle: &[char], case_sensitive: bool) -> bool {
    at + needle.len() <= text.len()
        && text[at..at + needle.len()]
            .iter()
            .zip(needle)
            .all(|(a, b)| if case_sensitive { a == b } else { fold(*a) == fold(*b) })
}

fn find(text: &[char], needle: &[char], from: usize, case_sensitive: bool) -> Option<usize> {
    (from..text.len()).find(|&at| matches_at(text, at, needle, case_sensitive))
}

/// What may follow a whole folder name: a separator, a line end or a quote (not a space: names have spaces).
fn is_boundary(next: char) -> bool {
    matches!(next, '\\' | '/' | '\n' | '\r' | '"' | '\'')
}

/// Replaces `folder` where it is a whole folder: followed by a separator, a line end, a quote or nothing.
fn replace_folder(text: &str, folder: &str, replacement: &str, case_sensitive: bool) -> String {
    let text: Vec<char> = text.chars().collect();
    let needle: Vec<char> = folder.chars().collect();
    let mut result = String::new();
    let mut index = 0;
    while index < text.len() {
        let Some(found) = find(&text, &needle, index, case_sensitive) else { break };
        let end = found + needle.len();
        if end < text.len() && !is_boundary(text[end]) {
            result.extend(&text[index..end]);
            index = end;
            continue;
        }
        result.extend(&text[index..found]);
        result.push_str(replacement);
        index = end;
    }
    result.extend(&text[index..]);
    result
}

/// Replaces `name` where it is a whole path segment (between separators or the text's ends).
fn replace_segment(text: &str, name: &str, replacement: &str, case_sensitive: bool) -> String {
    let text: Vec<char> = text.chars().collect();
    let needle: Vec<char> = name.chars().collect();
    let mut result = String::new();
    let mut index = 0;
    while index < text.len() {
        let Some(found) = find(&text, &needle, index, case_sensitive) else { break };
        let end = found + needle.len();
        let before = if found == 0 { ' ' } else { text[found - 1] };
        // The end of the text ends a folder name too.
        let after = if end >= text.len() { '/' } else { text[end] };
        if matches!(before, '\\' | '/') && is_boundary(after) {
            result.extend(&text[index..found]);
            result.push_str(replacement);
            index = end;
            continue;
        }
        result.extend(&text[index..found + 1]);
        index = found + 1;
    }
    result.extend(&text[index..]);
    result
}
