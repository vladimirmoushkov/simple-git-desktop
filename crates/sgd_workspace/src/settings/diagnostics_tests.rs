//! Port of the report parts of `DiagnosticsTests` (tests/SimpleGit.Workspace.Tests/DiagnosticsTests.cs): the text,
//! what it hides and the edition. The Settings-group tests are in `settings_dialog_tests.rs`.
//!
//! Not ported here: `Without_a_repository_the_text_says_none_is_open` and `DiagnosticsGitTests` need
//! `SettingsFeature.CollectDiagnosticsAsync`, which stays with the lead (see `diagnostics_report.rs`); the report's
//! own "none open" line is covered by `unknown_facts_say_so_and_a_bare_repository_has_no_speed_up_lines`.

use std::path::{MAIN_SEPARATOR, Path, PathBuf};

use super::*;
use crate::platform::{OsFamily, ThemePreference};

const HOME: &str = if cfg!(windows) {
    r"C:\Users\Mira Okafor"
} else if cfg!(target_os = "macos") {
    "/Users/Mira Okafor"
} else {
    "/home/Mira Okafor"
};

fn under(root: &str, parts: &[&str]) -> String {
    let mut path = PathBuf::from(root);
    for part in parts {
        path.push(part);
    }
    path.to_string_lossy().into_owned()
}

fn facts(repository: Option<RepositoryDiagnostics>, open: bool) -> DiagnosticsFacts {
    DiagnosticsFacts {
        app_version: "0.34.0".into(),
        edition: "Windows MSI or zip".into(),
        operating_system: "Windows 11 (10.0.26100)".into(),
        runtime: "Rust 1.100".into(),
        process_architecture: "x64".into(),
        os_architecture: "x64".into(),
        git_version: Some("git version 2.47.1.windows.1".into()),
        git_path: Some(under(HOME, &["scoop", "apps", "git", "current", "cmd", "git.exe"])),
        git_chosen_in_settings: true,
        ui_scale: 1.5,
        theme: ThemePreference::System,
        is_dark: true,
        repository_open: open,
        repository: repository.or(Some(RepositoryDiagnostics {
            bare: false,
            worktrees: Some(3),
            submodules: Some(2),
            remotes: Some(1),
            file_monitor: Some("on".into()),
            untracked_cache: Some("on".into()),
            operation: None,
        })),
    }
}

#[test]
fn the_text_has_one_fact_per_line_and_the_home_folder_as_a_tilde() {
    let text = DiagnosticsReport::format(&facts(None, true), Some(HOME), Some("mira"));
    let s = MAIN_SEPARATOR;
    let expected = [
        "Simple Git Desktop 0.34.0".to_string(),
        "Edition: Windows MSI or zip".into(),
        "OS: Windows 11 (10.0.26100)".into(),
        "Runtime: Rust 1.100".into(),
        "Architecture: x64".into(),
        "Git: git version 2.47.1.windows.1".into(),
        format!("Git path: ~{s}scoop{s}apps{s}git{s}current{s}cmd{s}git.exe (chosen in Settings)"),
        "UI scale: 150 %".into(),
        "Theme: dark (follows the system)".into(),
        "Repository: open".into(),
        "  Worktrees: 3".into(),
        "  Submodules (initialized): 2".into(),
        "  Remotes: 1".into(),
        "  core.fsmonitor: on".into(),
        "  core.untrackedCache: on".into(),
        String::new(),
    ]
    .join("\n");
    assert_eq!(text, expected);
}

#[test]
fn unknown_facts_say_so_and_a_bare_repository_has_no_speed_up_lines() {
    let bare = RepositoryDiagnostics {
        bare: true,
        worktrees: None,
        submodules: None,
        remotes: Some(2),
        file_monitor: None,
        untracked_cache: None,
        operation: Some("merge".into()),
    };
    let mut open = facts(Some(bare), true);
    open.git_version = None;
    open.process_architecture = "arm64".into();
    open.theme = ThemePreference::Light;
    open.is_dark = false;
    open.git_chosen_in_settings = false;
    let text = DiagnosticsReport::format(&open, Some(HOME), Some("mira"));
    assert!(text.contains("\nArchitecture: arm64 (OS x64)\n"));
    assert!(text.contains("\nGit: unknown\n"));
    assert!(text.contains("(found automatically)\n"));
    assert!(text.contains("\nTheme: light (Light chosen)\n"));
    assert!(text.contains(
        "\nRepository: open (bare)\n  Worktrees: unknown\n  Submodules (initialized): unknown\n  Remotes: 2\n  In progress: merge\n"
    ));
    assert!(!text.contains("core."));

    let mut closed = facts(None, false);
    closed.git_version = None;
    closed.git_path = None;
    let none = DiagnosticsReport::format(&closed, Some(HOME), Some("mira"));
    assert!(none.contains("\nGit: not found\n"));
    assert!(!none.contains("Git path"));
    assert!(none.ends_with("\nRepository: none open\n"));
}

#[test]
fn paths_lose_the_home_folder_and_any_folder_named_like_the_user() {
    let other = if cfg!(windows) { r"D:\" } else { "/opt" };
    let hide = |path: &str| DiagnosticsReport::hide_personal(path, Some(HOME), Some("mira"));
    let s = MAIN_SEPARATOR;
    assert_eq!(hide(&under(HOME, &["bin", "git"])), format!("~{s}bin{s}git"));
    assert_eq!(hide(HOME), "~");
    assert_eq!(hide(&under(other, &["tools", "mira", "git"])), under(other, &["tools", "<user>", "git"]));
    // The home folder's own name counts too: it can differ from the user name.
    assert_eq!(hide(&under(other, &["backup", "Mira Okafor", "git"])), under(other, &["backup", "<user>", "git"]));
    assert_eq!(hide(&under(other, &["users", "mira"])), under(other, &["users", "<user>"]));
    // Only whole folder names.
    assert_eq!(hide(&under(other, &["miranda", "git"])), under(other, &["miranda", "git"]));
    if cfg!(windows) {
        assert_eq!(hide(r"c:\users\mira okafor\cmd\git.exe"), r"~\cmd\git.exe");
        assert_eq!(hide("C:/Users/Mira Okafor/cmd/git.exe"), "~/cmd/git.exe");
    }
    let _ = Path::new(HOME);
}

#[test]
fn the_edition_follows_the_package() {
    for (os, packaged, process, expected) in [
        (OsFamily::Windows, true, Some("SimpleGitDesktop"), "Microsoft Store package"),
        (OsFamily::Windows, false, Some("SimpleGitDesktop"), "Windows MSI or zip"),
        (OsFamily::MacOs, false, Some("SimpleGitDesktop"), "macOS"),
        (OsFamily::Linux, false, Some("simplegitdesktop"), "Linux"),
        (OsFamily::Windows, false, Some("SimpleGit.Desktop"), "Windows MSI or zip, development build"),
        (OsFamily::Linux, false, None, "Linux"),
    ] {
        assert_eq!(DiagnosticsReport::edition(os, packaged, process), expected, "{os:?} {packaged} {process:?}");
    }
}

#[test]
fn the_os_name_follows_the_platform() {
    assert_eq!(
        DiagnosticsReport::operating_system_name(OsFamily::Windows, "10.0.26100", None),
        "Windows 11 (10.0.26100)"
    );
    assert_eq!(
        DiagnosticsReport::operating_system_name(OsFamily::Windows, "10.0.19045", None),
        "Windows 10 (10.0.19045)"
    );
    assert_eq!(DiagnosticsReport::operating_system_name(OsFamily::MacOs, "15.2.0", None), "macOS 15.2.0");
    assert_eq!(
        DiagnosticsReport::operating_system_name(OsFamily::Linux, "6.8.0", Some("Ubuntu 24.04.1 LTS")),
        "Ubuntu 24.04.1 LTS (Linux 6.8.0)"
    );
}
