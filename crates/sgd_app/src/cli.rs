//! The command-line modes that never open a window: `--version` and `--help`. They run before GPUI starts, so they
//! are instant and work without a display (the packaging smoke tests and the macOS bundle check start the app this
//! way). Any other argument is the checkout to open, as in the C# app.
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
        "{}\n\nUsage: SimpleGitDesktop [PATH-TO-CHECKOUT]\n       SimpleGitDesktop --version | --help\n\n\
         Opens the checkout at PATH (a linked worktree too).\n\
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
        _ => Action::Run,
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
                    SetStdHandle(which, file.into_raw_handle().cast());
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
        assert!(matches!(parse(&args(&["--selfcheck", "--area", "all"])), Action::Run));
    }

    #[test]
    fn help_names_the_usage() {
        let Action::Print(text) = parse(&args(&["--help"])) else { panic!("--help must print") };
        assert!(text.contains("Usage: SimpleGitDesktop"), "{text}");
    }
}
