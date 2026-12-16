//! Port of the adapter contracts of `Platform/PlatformAdapters.cs`. The small
//! types the foundation needed (`OsFamily`, `OsInfo`, `ThemePreference`) stay in `platform/mod.rs`;
//! the theme service is in `theme_service.rs`.
//!
//! Implementations live in `sgd_app::platform`, one small adapter per concern. Nothing in this crate knows which OS
//! it runs on except through these.
//!
//! How the C# `Task` members became Rust:
//! - Launching (`ShellLauncher`, `EditorLauncher`) and `HttpFetcher` are **blocking** functions on `Send + Sync`
//!   traits: the C# ran them on the thread pool (`Task.Run`), and callers here do the same with
//!   `cx.background_spawn`, as the Git functions of `sgd_core` are called. A launch can wait for a DBus reply, and a
//!   fetch waits for the network, so neither may run on the UI thread.
//! - The clipboard and the pickers need the GPUI `App` (`cx.write_to_clipboard`, `cx.prompt_for_paths`), so they are
//!   UI-thread traits: `ClipboardService` writes at once, `FilePicker` returns a GPUI `Task` that resolves when the
//!   user has answered. They are held as `Rc<dyn …>`.
//!
//! `IFileWatcher` is `FileWatcher` in `file_watcher.rs`. Left out on purpose: `IWindowChrome` (comes with the
//! window); `PlatformServices` marks its seam.

use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Entity, Task};

use super::{EditorLauncher, FileWatcher, ThemeService};

/// Environment for credential helpers and SSH agents (`SSH_AUTH_SOCK`, GCM, askpass) passed to Git.
/// C#: `ICredentialEnvironment`.
pub trait CredentialEnvironment: Send + Sync {
    fn git_environment(&self) -> HashMap<String, String>;
}

/// Writes text to the system clipboard. UI thread. C#: `IClipboardService` (`SetTextAsync`).
pub trait ClipboardService {
    fn set_text(&self, text: &str, cx: &mut App) -> anyhow::Result<()>;
}

/// An HTTP answer: the status code and the body as text. C#: `HttpTextResponse`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpTextResponse {
    pub status_code: u16,
    pub body: String,
}

/// The app's only network access of its own (Git's traffic is Git's): one HTTPS GET of a public JSON document, for
/// the update check (`settings::UpdateCheck`). It sends the given User-Agent and Accept headers and nothing else: no
/// cookies, no credentials, no other headers. Only the desktop app's own start hands one to the update check; tests,
/// self-checks and renders never get one, so they never reach the network. C#: `IHttpFetcher`.
pub trait HttpFetcher: Send + Sync {
    /// GETs `uri` (https only) and returns the answer, whatever its status. Fails when there is no answer (offline, a
    /// refused connection, a TLS failure) or when `timeout` has passed since the call began: C# gives the call the
    /// caller's `CancellationToken`, which the update check cancels after its request limit; a blocking call cannot
    /// be cancelled from outside, so the limit is handed over as the time it may take.
    fn get_text(
        &self,
        uri: &str,
        user_agent: &str,
        accept: &str,
        timeout: Duration,
    ) -> anyhow::Result<HttpTextResponse>;
}

/// A launch that could not be started (no file manager, no terminal, missing path). C#: `ShellLaunchException`.
#[derive(Debug)]
pub struct ShellLaunchError {
    message: String,
    inner: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl ShellLaunchError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), inner: None }
    }

    pub fn with_inner(message: impl Into<String>, inner: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self { message: message.into(), inner: Some(Box::new(inner)) }
    }

    /// The user-facing message.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl From<crate::threading::InternalError> for ShellLaunchError {
    fn from(error: crate::threading::InternalError) -> Self {
        Self::new(error.launch_text())
    }
}

impl fmt::Display for ShellLaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ShellLaunchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.inner.as_deref().map(|inner| inner as &(dyn std::error::Error + 'static))
    }
}

impl From<std::io::Error> for ShellLaunchError {
    /// C#: `ProcessLauncher.RunAsync` turns `Win32Exception`, `IOException` and the like into a
    /// `ShellLaunchException` with the exception's message.
    fn from(error: std::io::Error) -> Self {
        Self::with_inner(error.to_string(), error)
    }
}

/// Opens folders, files, terminals and links with the OS. Every method starts the process and returns when it has
/// been started (blocking: call it with `cx.background_spawn`); failures are a `ShellLaunchError` with a user-facing
/// message. C#: `IShellLauncher`.
pub trait ShellLauncher: Send + Sync {
    /// Opens a folder in Explorer, Finder or the Linux file manager.
    fn open_folder(&self, path: &str) -> Result<(), ShellLaunchError>;

    /// Opens the containing folder with the file selected where the file manager supports it.
    fn reveal_file(&self, path: &str) -> Result<(), ShellLaunchError>;

    /// Opens a terminal whose working directory is `directory`.
    fn open_terminal(&self, directory: &str) -> Result<(), ShellLaunchError>;

    /// Opens a file with its default application.
    fn open_file(&self, path: &str) -> Result<(), ShellLaunchError>;

    /// Opens an http(s) link in the default browser (C#: `OpenUriAsync(Uri)`; the text is parsed by the launcher).
    fn open_uri(&self, uri: &str) -> Result<(), ShellLaunchError>;

    /// The launcher can run a command in a new terminal window (`run_in_terminal`).
    fn can_run_in_terminal(&self) -> bool {
        false
    }

    /// Runs `program` with `arguments` in a new terminal window that stays open, with `directory` as its working
    /// directory (R32's "Show commit in Terminal").
    fn run_in_terminal(&self, _directory: &str, _program: &str, _arguments: &[String]) -> Result<(), ShellLaunchError> {
        Err(ShellLaunchError::new("Running a command in a terminal is not supported on this system."))
    }
}

/// A file type filter for the pickers: a name and glob patterns such as `*.exe`. C#: `FileFilter`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFilter {
    pub name: String,
    pub patterns: Vec<String>,
}

impl FileFilter {
    pub fn new(name: impl Into<String>, patterns: &[&str]) -> Self {
        Self { name: name.into(), patterns: patterns.iter().map(|pattern| pattern.to_string()).collect() }
    }
}

/// Native file and folder pickers. Each resolves to `None` when the user cancels and fails when the system has no
/// dialog. UI thread (the dialog belongs to the window system); the returned task is awaited on the foreground.
/// C#: `IFilePicker`.
pub trait FilePicker {
    fn pick_folder(
        &self,
        title: &str,
        start_directory: Option<&str>,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<String>>>;

    fn pick_file(
        &self,
        title: &str,
        start_directory: Option<&str>,
        filters: &[FileFilter],
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<String>>>;

    fn pick_save_file(
        &self,
        title: &str,
        suggested_name: Option<&str>,
        start_directory: Option<&str>,
        filters: &[FileFilter],
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<String>>>;
}

/// The adapters a frontend hands to the shell. C#: `PlatformServices`. The HTTP client is not part of it: only the
/// desktop app's own start hands one to `UpdateCheck::enable`, so tests that build services never reach the network.
#[derive(Clone)]
pub struct PlatformServices {
    pub shell: Arc<dyn ShellLauncher>,
    /// C# reaches the editor launcher by `Shell is IEditorLauncher`; Rust has no such cast, so it is a field.
    pub editor: Arc<dyn EditorLauncher>,
    pub clipboard: Rc<dyn ClipboardService>,
    pub files: Rc<dyn FilePicker>,
    pub theme: Entity<ThemeService>,
    // pub chrome: Rc<dyn WindowChrome>,         // `IWindowChrome`: comes with the window.
    /// `IFileWatcher`: what the checkout watch listens to (`None` where the OS has no watcher yet: every
    /// activation then reads, as when a watch fails).
    pub watcher: Option<Arc<dyn FileWatcher>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launch_error_shows_its_message_and_keeps_its_cause() {
        let io = std::io::Error::new(std::io::ErrorKind::NotFound, "The system cannot find the file specified.");
        let error = ShellLaunchError::from(io);
        assert_eq!(error.to_string(), "The system cannot find the file specified.");
        assert!(std::error::Error::source(&error).is_some());
        let plain = ShellLaunchError::new("No terminal was found.");
        assert_eq!(plain.message(), "No terminal was found.");
        assert!(std::error::Error::source(&plain).is_none());
    }

    /// L6 of the review of the guards: a launch that panicked is not described as a read.
    #[test]
    fn a_launch_that_panicked_says_so_in_its_own_words() {
        let result: Result<(), ShellLaunchError> = futures::executor::block_on(crate::threading::caught_into(async {
            if true {
                panic!("the launcher failed");
            }
            Ok(())
        }));
        let text = result.unwrap_err().to_string();
        assert!(text.contains("the launcher failed") && text.contains("opened"), "{text}");
        assert!(!text.contains("would have shown") && !text.contains("Nothing was changed"), "{text}");
    }

    struct Minimal;

    impl ShellLauncher for Minimal {
        fn open_folder(&self, _: &str) -> Result<(), ShellLaunchError> {
            Ok(())
        }
        fn reveal_file(&self, _: &str) -> Result<(), ShellLaunchError> {
            Ok(())
        }
        fn open_terminal(&self, _: &str) -> Result<(), ShellLaunchError> {
            Ok(())
        }
        fn open_file(&self, _: &str) -> Result<(), ShellLaunchError> {
            Ok(())
        }
        fn open_uri(&self, _: &str) -> Result<(), ShellLaunchError> {
            Ok(())
        }
    }

    #[test]
    fn a_launcher_without_terminal_commands_says_so() {
        let launcher = Minimal;
        assert!(!launcher.can_run_in_terminal());
        let error = launcher.run_in_terminal("/x", "git", &[]).unwrap_err();
        assert_eq!(error.message(), "Running a command in a terminal is not supported on this system.");
    }
}
