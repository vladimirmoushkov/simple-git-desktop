//! Port of `Desktop/Platform/Shell/ProcessLauncher.cs`: process start helpers shared by the per-OS launchers.
//!
//! Everything that starts a program goes through `StepRunner`, so the launch logic is tested with a recording runner
//! and no test ever starts a real editor, terminal, file manager or browser. `OsStepRunner` is the real one.
//! Blocking: the launchers run on a background thread (the C# ran them in `Task.Run`).
//!
//! Deviation: a started program is not waited for, but a small thread reaps it so no zombie stays behind on Linux and
//! macOS (.NET reaps children itself).

use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sgd_workspace::platform::ShellLaunchError;
use url::Url;

/// What starts programs. C#: the static `ProcessLauncher.Start`, `StartAndWait` and `ShellOpen`.
pub trait StepRunner: Send + Sync {
    /// Starts a program with arguments passed one by one (no command-line string building) and releases it.
    /// `raw_arguments` replaces `arguments` for programs that parse their own command line (Explorer's `/select,`;
    /// Windows only).
    fn start(
        &self,
        file_name: &str,
        arguments: &[String],
        working_directory: Option<&str>,
        raw_arguments: Option<&str>,
    ) -> io::Result<()>;

    /// Starts a program and waits up to `timeout` for its exit code (`None` when it is still running).
    fn start_and_wait(&self, file_name: &str, arguments: &[String], timeout: Duration) -> io::Result<Option<i32>>;

    /// Opens a document, folder or URL with the OS default handler (Windows ShellExecute); with `parameters`, runs a
    /// program with them in its own window.
    fn shell_open(&self, target: &str, parameters: Option<&str>, working_directory: Option<&str>) -> io::Result<()>;
}

/// The runner for this machine.
pub struct OsStepRunner;

impl StepRunner for OsStepRunner {
    fn start(
        &self,
        file_name: &str,
        arguments: &[String],
        working_directory: Option<&str>,
        raw_arguments: Option<&str>,
    ) -> io::Result<()> {
        let mut command = Command::new(file_name);
        match raw_arguments {
            Some(raw) => set_raw_arguments(&mut command, raw),
            None => {
                command.args(arguments);
            }
        }
        if let Some(directory) = working_directory {
            command.current_dir(directory);
        }
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        reap(command.spawn()?);
        Ok(())
    }

    fn start_and_wait(&self, file_name: &str, arguments: &[String], timeout: Duration) -> io::Result<Option<i32>> {
        let mut command = Command::new(file_name);
        command.args(arguments).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        hide_window(&mut command);
        let mut child = command.spawn()?;
        // Drain the pipes so the child never blocks on a full buffer.
        if let Some(mut output) = child.stdout.take() {
            std::thread::spawn(move || {
                let _ = io::copy(&mut output, &mut io::sink());
            });
        }
        if let Some(mut error) = child.stderr.take() {
            std::thread::spawn(move || {
                let _ = io::copy(&mut error, &mut io::sink());
            });
        }
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(Some(status.code().unwrap_or(-1)));
            }
            if Instant::now() >= deadline {
                reap(child);
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn shell_open(&self, target: &str, parameters: Option<&str>, working_directory: Option<&str>) -> io::Result<()> {
        shell_execute(target, parameters, working_directory)
    }
}

/// Waits for the child on a thread of its own, so it never becomes a zombie, and forgets it.
fn reap(mut child: std::process::Child) {
    let _ = std::thread::Builder::new().name("sgd-reap".into()).spawn(move || {
        let _ = child.wait();
    });
}

#[cfg(windows)]
fn set_raw_arguments(command: &mut Command, raw: &str) {
    use std::os::windows::process::CommandExt;
    command.raw_arg(raw);
}

#[cfg(not(windows))]
fn set_raw_arguments(command: &mut Command, raw: &str) {
    // Raw command lines are a Windows notion; no plan builds one elsewhere.
    command.args(raw.split_whitespace());
}

/// `CreateNoWindow = true`.
#[cfg(windows)]
fn hide_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000);
}

#[cfg(not(windows))]
fn hide_window(_command: &mut Command) {}

#[cfg(windows)]
fn shell_execute(target: &str, parameters: Option<&str>, working_directory: Option<&str>) -> io::Result<()> {
    use std::ffi::c_void;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            window: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> *mut c_void;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, options: u32) -> i32;
        fn CoUninitialize();
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const SW_SHOWNORMAL: i32 = 1;

    let file = wide(target);
    let parameters = parameters.map(wide);
    let directory = working_directory.map(wide);
    // SAFETY: every pointer is NUL-terminated UTF-16 that lives through the call (or null). Shell extensions behind
    // ShellExecute may need a COM apartment, so this thread joins one for the call and leaves it afterwards (when the
    // thread already had another kind, the call still works and nothing is left).
    unsafe {
        let initialised = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) >= 0;
        let result = ShellExecuteW(
            std::ptr::null_mut(),
            std::ptr::null(),
            file.as_ptr(),
            parameters.as_ref().map_or(std::ptr::null(), |text| text.as_ptr()),
            directory.as_ref().map_or(std::ptr::null(), |text| text.as_ptr()),
            SW_SHOWNORMAL,
        );
        if initialised {
            CoUninitialize();
        }
        // Values above 32 mean success; the rest are error codes.
        let code = result as isize;
        if code > 32 { Ok(()) } else { Err(io::Error::other(format!("ShellExecute failed with code {code}."))) }
    }
}

#[cfg(not(windows))]
fn shell_execute(_target: &str, _parameters: Option<&str>, _working_directory: Option<&str>) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "Opening through the shell is a Windows feature."))
}

/// A folder that exists, as a full path without a trailing separator.
pub fn require_folder(path: &str) -> Result<String, ShellLaunchError> {
    let full = full_path(path)?;
    if !Path::new(&full).is_dir() {
        return Err(ShellLaunchError::new(format!("The folder {full} does not exist.")));
    }
    Ok(full)
}

/// A file that exists, as a full path.
pub fn require_file(path: &str) -> Result<String, ShellLaunchError> {
    let full = full_path(path)?;
    if !Path::new(&full).is_file() {
        return Err(ShellLaunchError::new(format!("The file {full} does not exist.")));
    }
    Ok(full)
}

/// A file or a folder (reveal accepts both), or a link, which is shown as what it is.
pub fn require_item(path: &str) -> Result<String, ShellLaunchError> {
    let full = full_path(path)?;
    if Path::new(&full).symlink_metadata().is_err() {
        return Err(ShellLaunchError::new(format!("{full} does not exist.")));
    }
    Ok(full)
}

/// An absolute http or https address.
pub fn require_web_uri(uri: &str) -> Result<Url, ShellLaunchError> {
    match Url::parse(uri) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => Ok(url),
        _ => Err(ShellLaunchError::new("Only http and https links can be opened.")),
    }
}

/// `Path.GetFullPath` and then `Path.TrimEndingDirectorySeparator`: the absolute path with `.` and `..` resolved
/// lexically and no trailing separator (except for a root).
pub fn full_path(path: &str) -> Result<String, ShellLaunchError> {
    if path.trim().is_empty() {
        return Err(ShellLaunchError::new("No path was given."));
    }
    let invalid = || ShellLaunchError::new(format!("{path} is not a valid path."));
    if path.contains('\0') {
        return Err(invalid());
    }
    let absolute = std::path::absolute(path).map_err(|_| invalid())?;
    let mut resolved = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            other => resolved.push(other.as_os_str()),
        }
    }
    Ok(resolved.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_paths_are_absolute_clean_and_without_a_trailing_separator() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        std::fs::create_dir(root.join("repo")).unwrap();
        std::fs::write(root.join("repo").join("a.txt"), "").unwrap();

        let dotted = format!("{}{}repo{}.{}..{}repo{}", root.display(), MAIN, MAIN, MAIN, MAIN, MAIN);
        assert_eq!(full_path(&dotted).unwrap(), root.join("repo").to_string_lossy());
        assert_eq!(require_folder(&dotted).unwrap(), root.join("repo").to_string_lossy());
        assert_eq!(
            require_file(&root.join("repo").join("a.txt").to_string_lossy()).unwrap(),
            root.join("repo").join("a.txt").to_string_lossy()
        );
        assert!(Path::new(&full_path("relative").unwrap()).is_absolute());
        assert!(require_item(&root.join("repo").to_string_lossy()).is_ok());
        assert!(require_item(&root.join("repo").join("a.txt").to_string_lossy()).is_ok());
    }

    const MAIN: char = std::path::MAIN_SEPARATOR;

    #[test]
    fn a_missing_or_wrong_kind_of_path_says_what_is_wrong() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let file = root.join("a.txt");
        std::fs::write(&file, "").unwrap();
        let missing = root.join("missing").to_string_lossy().into_owned();

        assert_eq!(require_folder(&missing).unwrap_err().message(), format!("The folder {missing} does not exist."));
        assert_eq!(require_file(&missing).unwrap_err().message(), format!("The file {missing} does not exist."));
        assert_eq!(require_item(&missing).unwrap_err().message(), format!("{missing} does not exist."));
        #[cfg(unix)]
        {
            let link = root.join("link");
            std::os::unix::fs::symlink("missing", &link).unwrap();
            assert!(require_item(&link.to_string_lossy()).is_ok());
            assert!(require_file(&link.to_string_lossy()).is_err());
        }
        assert!(require_folder(&file.to_string_lossy()).is_err());
        assert!(require_file(&root.to_string_lossy()).is_err());
        assert_eq!(require_folder("").unwrap_err().message(), "No path was given.");
        assert_eq!(require_folder("   ").unwrap_err().message(), "No path was given.");
        assert_eq!(require_folder("a\0b").unwrap_err().message(), "a\0b is not a valid path.");
    }

    #[test]
    fn only_web_links_can_be_opened() {
        assert_eq!(require_web_uri("https://example.com").unwrap().as_str(), "https://example.com/");
        assert!(require_web_uri("http://example.com/x").is_ok());
        for refused in [
            "file:///C:/Windows/System32/calc.exe",
            "ftp://example.com",
            "calc.exe",
            "relative/page",
            "mailto:a@example.com",
            "",
        ] {
            assert_eq!(
                require_web_uri(refused).unwrap_err().message(),
                "Only http and https links can be opened.",
                "{refused}"
            );
        }
    }
}
