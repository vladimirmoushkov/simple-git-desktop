//! The command-line modes that never open a window: `--version` and `--help`, and the headless `--selfcheck` and
//! `--shots` (see `selfcheck`). `--version` and `--help` run before GPUI starts, so they are instant and work without a
//! display (the packaging smoke tests and the macOS bundle check start the app this way). Any other argument is the
//! checkout to open, as in the C# app.
//!
//! On Windows the release executable is a GUI-subsystem program: a terminal does not wait for it and gives it no
//! console. [`attach_parent_console`] connects it to the console of the process that started it, when there is one,
//! so that text printed by a mode that is run from a terminal is seen. When the output is redirected to a file or a
//! pipe (the smoke tests do that) the redirection is kept. The headless modes that print (a self-check) call it too.

/// What `main` does with the command line.
pub enum Action {
    /// Print this text to the standard output and exit with 0.
    Print(String),
    /// Start the application.
    Run,
    /// `--selfcheck` or `--shots`: a headless mode, run by `selfcheck::run` (it never shows a window).
    Headless(Headless),
    /// A command line that makes no sense: print this text to the standard error and exit with 2.
    Usage(String),
}

/// Which headless mode, and its options (C#: `Program.cs` and `AreaRunner`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Headless {
    pub mode: HeadlessMode,
    /// `--area <name>`; the default is `shell`.
    pub area: String,
    /// `--repo <checkout>`.
    pub repository: Option<std::path::PathBuf>,
    /// `--large <checkout>`.
    pub large: Option<std::path::PathBuf>,
    /// `--filter <text>` (self-check only): the checks whose name contains the text.
    pub filter: Option<String>,
    /// `--list` (self-check only): print the checks of the area and exit.
    pub list: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeadlessMode {
    SelfCheck,
    /// `--shots <dir>`.
    Shots(std::path::PathBuf),
}

/// The text of `--version`: the product name, the version and, when the build knew it, the commit.
pub fn version_text() -> String {
    let commit = env!("SGD_COMMIT");
    if commit.is_empty() {
        format!("Simple Git Desktop {}", env!("CARGO_PKG_VERSION"))
    } else {
        format!("Simple Git Desktop {} ({commit})", env!("CARGO_PKG_VERSION"))
    }
}

fn help_text() -> String {
    format!(
        "{}\n\nUsage: SimpleGitDesktop [PATH-TO-CHECKOUT]\n       SimpleGitDesktop --version | --help\n       \
         SimpleGitDesktop --selfcheck [--area shell|header|changes|history|cherrypick|settings|submodules|all]\n       \
         SimpleGitDesktop --shots DIRECTORY [--area NAME]\n\n\
         Opens the checkout at PATH (a linked worktree too).\n\
         --selfcheck runs the area's checks on the real window without showing it (exit code 0: all passed);\n\
         --shots renders the area's states to PNG files.\n\
         Launch again to return to the default window. A checkout path gets its own window.\n\
         SIMPLE_GIT_DESKTOP_SETTINGS_PATH names another settings file.\n\
         https://github.com/vladimirmoushkov/simple-git-desktop",
        version_text()
    )
}

/// Decides from the arguments (without the program name) whether this run only prints something.
pub fn parse(arguments: &[std::ffi::OsString]) -> Action {
    match arguments.first().and_then(|first| first.to_str()) {
        Some("--version" | "-V") => Action::Print(version_text()),
        Some("--help" | "-h" | "-?") => Action::Print(help_text()),
        Some("--selfcheck" | "--shots") => match parse_headless(arguments) {
            Ok(headless) => Action::Headless(headless),
            Err(message) => Action::Usage(message),
        },
        // A `--`-style argument that names no mode is a typo, not a checkout: launching the app on it would open
        // nothing and hide the mistake. A single dash can still be a folder name.
        Some(other) if other.starts_with("--") => Action::Usage(format!("Unknown option \"{other}\".")),
        _ => Action::Run,
    }
}

/// `--selfcheck [--area <a>] [--repo <path>] [--large <path>] [--filter <text>] [--list]` or
/// `--shots <dir> [--area <a>] [--repo <path>] [--large <path>]`, the options in any order (C#: `Program.cs`).
fn parse_headless(arguments: &[std::ffi::OsString]) -> Result<Headless, String> {
    let mut mode = None;
    let mut headless = Headless {
        mode: HeadlessMode::SelfCheck,
        area: "shell".into(),
        repository: None,
        large: None,
        filter: None,
        list: false,
    };
    let mut rest = arguments.iter();
    while let Some(argument) = rest.next() {
        let name = argument.to_str().unwrap_or_default();
        let mut value = |what: &str| rest.next().ok_or_else(|| format!("{name} needs {what}."));
        match name {
            "--selfcheck" => mode = Some(HeadlessMode::SelfCheck),
            "--shots" => mode = Some(HeadlessMode::Shots(value("a folder for the renders")?.into())),
            "--area" => {
                headless.area =
                    value("an area name")?.to_str().ok_or("the area name is not text.")?.to_ascii_lowercase()
            }
            "--repo" => headless.repository = Some(value("a checkout")?.into()),
            "--large" => headless.large = Some(value("a checkout")?.into()),
            "--filter" => headless.filter = Some(value("a text")?.to_string_lossy().into_owned()),
            "--list" => headless.list = true,
            other => return Err(format!("Unknown option \u{201c}{other}\u{201d} for {}.", mode_name(mode.as_ref()))),
        }
    }
    headless.mode = mode.ok_or("Use --selfcheck or --shots <folder>.")?;
    Ok(headless)
}

fn mode_name(mode: Option<&HeadlessMode>) -> &'static str {
    match mode {
        Some(HeadlessMode::Shots(_)) => "--shots",
        _ => "--selfcheck",
    }
}

/// Windows: attaches to the parent's console and points the standard handles that are not redirected at it.
/// Nothing on other systems, where the program always has its terminal.
pub fn attach_parent_console() {
    #[cfg(windows)]
    windows::attach_parent_console();
}

#[cfg(windows)]
mod windows {
    use std::fs::OpenOptions;
    use std::os::windows::io::IntoRawHandle;

    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_INPUT_HANDLE: u32 = -10_i32 as u32;
    const STD_OUTPUT_HANDLE: u32 = -11_i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12_i32 as u32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
        fn GetStdHandle(which: u32) -> *mut core::ffi::c_void;
        fn SetStdHandle(which: u32, handle: *mut core::ffi::c_void) -> i32;
    }

    pub fn attach_parent_console() {
        // SAFETY: plain Win32 calls with valid constants; a failed attach (no parent console) is not an error.
        unsafe {
            if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                return;
            }
            for (which, device, write) in [
                (STD_OUTPUT_HANDLE, "CONOUT$", true),
                (STD_ERROR_HANDLE, "CONOUT$", true),
                (STD_INPUT_HANDLE, "CONIN$", false),
            ] {
                let current = GetStdHandle(which);
                // Null: the process was started without this handle. -1: invalid. Anything else is a redirection.
                if !current.is_null() && current as isize != -1 {
                    continue;
                }
                let file = OpenOptions::new().read(!write).write(write).open(device);
                if let Ok(file) = file {
                    SetStdHandle(which, file.into_raw_handle());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn version_prints_the_product_and_the_version() {
        let Action::Print(text) = parse(&args(&["--version"])) else { panic!("--version must print") };
        assert!(text.starts_with("Simple Git Desktop "), "{text}");
        assert!(text.contains(env!("CARGO_PKG_VERSION")), "{text}");
        assert!(matches!(parse(&args(&["-V"])), Action::Print(_)));
    }

    #[test]
    fn a_path_or_nothing_runs_the_app() {
        assert!(matches!(parse(&args(&[])), Action::Run));
        assert!(matches!(parse(&args(&["C:/work/checkout"])), Action::Run));
    }

    #[test]
    fn the_headless_modes_take_their_options_in_any_order() {
        let Action::Headless(check) = parse(&args(&["--selfcheck", "--area", "All", "--filter", "stash"])) else {
            panic!("--selfcheck is a headless mode")
        };
        assert_eq!(check.mode, HeadlessMode::SelfCheck);
        assert_eq!((check.area.as_str(), check.filter.as_deref()), ("all", Some("stash")));
        let Action::Headless(shots) = parse(&args(&["--shots", "out", "--area", "history", "--repo", "c"])) else {
            panic!("--shots is a headless mode")
        };
        assert_eq!(shots.mode, HeadlessMode::Shots("out".into()));
        assert_eq!((shots.area.as_str(), shots.repository), ("history", Some("c".into())));
        // The default area is the shell, as in the C# app.
        let Action::Headless(plain) = parse(&args(&["--selfcheck"])) else { panic!() };
        assert_eq!(plain.area, "shell");
    }

    #[test]
    fn an_unknown_option_is_a_usage_error_and_not_a_checkout_to_open() {
        let Action::Usage(message) = parse(&args(&["--bogus"])) else { panic!("--bogus is no checkout") };
        assert!(message.contains("--bogus"), "{message}");
        // A path that merely looks like an option still opens; a folder may start with a dash.
        assert!(matches!(parse(&args(&["-weird/path"])), Action::Run));
    }

    #[test]
    fn a_headless_command_line_that_makes_no_sense_is_a_usage_error() {
        assert!(matches!(parse(&args(&["--shots"])), Action::Usage(_)));
        assert!(matches!(parse(&args(&["--selfcheck", "--area"])), Action::Usage(_)));
        assert!(matches!(parse(&args(&["--selfcheck", "--bogus"])), Action::Usage(_)));
    }

    #[test]
    fn help_names_the_usage() {
        let Action::Print(text) = parse(&args(&["--help"])) else { panic!("--help must print") };
        assert!(text.contains("Usage: SimpleGitDesktop"), "{text}");
    }
}
