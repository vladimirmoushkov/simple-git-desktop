//! A `SettingsHost` over fakes for the dialog tests: the Rust side of C#'s `TestShell` (SettingsDialogTests.cs).
//! Throwaway settings in a temporary folder, a recording launcher, a fake theme, platform adapters that do nothing, a
//! `ManualClock` and a shell that records what the dialogs ask of it. Git is not needed unless a test opens a
//! checkout (`TestHost::open_checkout`, which makes a disposable repository with a private Git configuration).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui::{App, AppContext as _, Entity, Task, TestAppContext};
use sgd_core::{Git, RepositoryLocation};

use super::settings_host::{OpenCheckout, SettingsHost, SettingsShell};
use super::{AppSettings, ReleaseVersion, SettingsLocation, SettingsStore, UpdateCheck};
use crate::dialogs::{Completion, DialogService};
use crate::operations::OperationTracker;
use crate::platform::fake_probe::FakeProbe;
use crate::platform::{
    ClipboardService, EditorLauncher, FileFilter, FilePicker, OsInfo, PlatformServices, ShellLaunchError,
    ShellLauncher, ThemePreference, ThemeService, ToolDiscovery,
};
use crate::threading::ManualClock;

/// Records what it was asked to open.
#[derive(Default)]
pub(super) struct RecordingLauncher {
    pub calls: Mutex<Vec<String>>,
}

impl RecordingLauncher {
    fn record(&self, call: String) -> Result<(), ShellLaunchError> {
        self.calls.lock().unwrap().push(call);
        Ok(())
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl ShellLauncher for RecordingLauncher {
    fn open_folder(&self, path: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("folder {path}"))
    }
    fn reveal_file(&self, path: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("reveal {path}"))
    }
    fn open_terminal(&self, directory: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("terminal {directory}"))
    }
    fn open_file(&self, path: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("file {path}"))
    }
    fn open_uri(&self, uri: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("uri {uri}"))
    }
}

impl EditorLauncher for RecordingLauncher {
    fn open_in_editor(&self, editor_path: Option<&str>, file: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("editor {} {file}", editor_path.unwrap_or("(default)")))
    }
}

struct NoClipboard;

impl ClipboardService for NoClipboard {
    fn set_text(&self, _text: &str, _cx: &mut App) -> anyhow::Result<()> {
        Ok(())
    }
}

/// A picker that answers one canned path (or cancels) and records the titles it was asked with.
#[derive(Default)]
pub(super) struct FakePicker {
    pub answer: RefCell<Option<String>>,
    /// The system cannot show a dialog.
    pub unavailable: std::cell::Cell<bool>,
    pub asked: RefCell<Vec<String>>,
}

impl FilePicker for FakePicker {
    fn pick_folder(&self, title: &str, _start: Option<&str>, _cx: &mut App) -> Task<anyhow::Result<Option<String>>> {
        self.asked.borrow_mut().push(title.to_string());
        Task::ready(Ok(self.answer.borrow().clone()))
    }

    fn pick_file(
        &self,
        title: &str,
        _start: Option<&str>,
        _filters: &[FileFilter],
        _cx: &mut App,
    ) -> Task<anyhow::Result<Option<String>>> {
        self.asked.borrow_mut().push(title.to_string());
        if self.unavailable.get() {
            return Task::ready(Err(anyhow::anyhow!("File dialogs are not available.")));
        }
        Task::ready(Ok(self.answer.borrow().clone()))
    }

    fn pick_save_file(
        &self,
        title: &str,
        _suggested: Option<&str>,
        _start: Option<&str>,
        _filters: &[FileFilter],
        _cx: &mut App,
    ) -> Task<anyhow::Result<Option<String>>> {
        self.asked.borrow_mut().push(title.to_string());
        Task::ready(Ok(self.answer.borrow().clone()))
    }
}

/// The shell's side: the open checkout and a record of what the dialogs asked.
#[derive(Default)]
pub(super) struct FakeShell {
    pub checkout: RefCell<Option<OpenCheckout>>,
    pub saved_repositories: RefCell<Vec<String>>,
    pub speed_ups: RefCell<Vec<(bool, String)>>,
}

impl SettingsShell for FakeShell {
    fn session(&self, _cx: &App) -> Option<OpenCheckout> {
        self.checkout.borrow().clone()
    }

    fn repository_saved(&self, common_directory: &str, _cx: &mut App) {
        self.saved_repositories.borrow_mut().push(common_directory.to_string());
    }

    fn apply_speed_up(&self, on: bool, _git: Git, location: RepositoryLocation, caption: String, _cx: &mut App) {
        let _ = location;
        self.speed_ups.borrow_mut().push((on, caption));
    }
}

/// Everything a settings test touches.
pub(super) struct TestHost {
    _root: tempfile::TempDir,
    pub root: PathBuf,
    pub host: SettingsHost,
    pub shell: Rc<FakeShell>,
    pub launcher: Arc<RecordingLauncher>,
    pub picker: Rc<FakePicker>,
}

impl TestHost {
    pub fn new(cx: &mut TestAppContext) -> Self {
        Self::with(|_| {}, false, cx)
    }

    /// `seed` edits the settings before the dialogs see them; `packaged` plays the Microsoft Store edition.
    pub fn with(seed: impl FnOnce(&mut AppSettings), packaged: bool, cx: &mut TestAppContext) -> Self {
        let root = tempfile::tempdir().expect("a temporary folder");
        let clock = ManualClock::new();
        let location = SettingsLocation::new(root.path().join("settings.json"));
        let settings = cx.new(|_| {
            let mut store = SettingsStore::with_clock(location, clock.clone());
            store.load();
            store
        });
        settings.update(cx, |store, cx| store.update_in(cx, seed));
        let preference = settings.read_with(cx, |store, _| store.current().theme);
        let theme = cx.new(|_| ThemeService::new(preference, false));
        let operations = cx.new(OperationTracker::new);
        let launcher = Arc::new(RecordingLauncher::default());
        let updates = {
            let (settings, operations, launcher, clock) =
                (settings.clone(), operations.clone(), launcher.clone(), clock.clone());
            cx.new(|cx| {
                UpdateCheck::new(settings, operations, launcher, clock, ReleaseVersion::parse("0.34.0"), packaged, cx)
            })
        };
        let dialogs = cx.new(|_| DialogService::new());
        let picker = Rc::new(FakePicker::default());
        let platform = PlatformServices {
            shell: launcher.clone(),
            editor: launcher.clone(),
            clipboard: Rc::new(NoClipboard),
            files: picker.clone(),
            theme,
            watcher: None,
        };
        let discovery = Arc::new(ToolDiscovery::new(Arc::new(FakeProbe::new(OsInfo::current()))));
        let shell = Rc::new(FakeShell::default());
        let host = cx.update(|cx| {
            SettingsHost::new(
                settings,
                dialogs,
                operations,
                updates,
                platform,
                discovery,
                clock.clone(),
                Git::native(Vec::new()),
                shell.clone(),
                cx,
            )
        });
        let root_path = root.path().to_path_buf();
        Self { _root: root, root: root_path, host, shell, launcher, picker }
    }

    pub fn current_settings(&self, cx: &TestAppContext) -> AppSettings {
        self.host.settings.read_with(cx, |store, _| store.current().clone())
    }

    pub fn theme(&self, cx: &TestAppContext) -> ThemePreference {
        self.host.platform.theme.read_with(cx, |theme, _| theme.preference())
    }

    pub fn notice(&self, cx: &TestAppContext) -> Option<String> {
        self.host.operations.read_with(cx, |tracker, _| tracker.notice().map(ToString::to_string))
    }

    /// Shows `dialog` (queued behind an open one, as `DialogService::show` does).
    pub fn show<D: crate::dialogs::DialogModel>(&self, dialog: &Entity<D>, cx: &mut TestAppContext) -> Completion {
        self.host.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx))
    }

    /// Runs the `git` command line in `directory` with the private configuration `open_checkout` wrote.
    pub fn git_cli(&self, directory: &Path, arguments: &[&str]) -> String {
        let executable = test_git().expect("Git");
        let output = Command::new(executable)
            .args(arguments)
            .current_dir(directory)
            .env("GIT_CONFIG_GLOBAL", self.root.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {arguments:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// A disposable repository with a private Git configuration, opened as the shell's checkout. `None` when Git is
    /// not installed (the caller skips the test).
    pub fn open_checkout(&self, name: &str) -> Option<(Git, RepositoryLocation, PathBuf)> {
        self.open_checkout_over(name, false)
    }

    /// `open_checkout` over the Git program, for the tests of Git's speed-ups: the built-in engine uses neither the
    /// file monitor nor the untracked cache, so the app offers them on the command route only.
    pub fn open_command_checkout(&self, name: &str) -> Option<(Git, RepositoryLocation, PathBuf)> {
        self.open_checkout_over(name, true)
    }

    fn open_checkout_over(&self, name: &str, command: bool) -> Option<(Git, RepositoryLocation, PathBuf)> {
        let executable = test_git()?;
        let config = self.root.join("gitconfig");
        std::fs::write(
            &config,
            "[user]\n\tname = Test\n\temail = test@example.invalid\n[init]\n\tdefaultBranch = main\n",
        )
        .ok()?;
        let variables = [
            ("GIT_CONFIG_GLOBAL".to_string(), config.to_string_lossy().into_owned()),
            ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
            ("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()),
        ];
        let directory = self.root.join(name);
        std::fs::create_dir_all(&directory).ok()?;
        let mut init = Command::new(&executable);
        init.args(["init", "--quiet"]).current_dir(&directory);
        for (key, value) in &variables {
            init.env(key, value);
        }
        assert!(init.status().ok()?.success(), "git init failed");
        // The engine under test reads the same identity from the repository: libgit2 holds the places of the global
        // configuration once for the whole test process, so no test may name its own.
        use std::io::Write as _;
        let local = Path::new(&directory).join(".git").join("config");
        let identity = "[user]\n\tname = Test\n\temail = test@example.invalid\n";
        std::fs::OpenOptions::new().append(true).open(local).ok()?.write_all(identity.as_bytes()).ok()?;
        let git = match command {
            true => Git::with_environment(executable, variables),
            false => Git::native(Vec::<(String, String)>::new()),
        };
        let location = git.open(Path::new(&directory)).ok()?;
        *self.shell.checkout.borrow_mut() = Some(OpenCheckout {
            git: git.clone(),
            location: location.clone(),
            main_path: directory.to_string_lossy().into_owned(),
            checkout_path: directory.to_string_lossy().into_owned(),
        });
        Some((git, location, directory))
    }
}

/// The Git these tests compare with: by its full path where the run names one (`git` on `PATH` may be a stand-in that
/// fails, as in CI's tripwire job), else the installed one; `None` without a Git.
fn test_git() -> Option<PathBuf> {
    match std::env::var_os("SIMPLE_GIT_DESKTOP_TEST_GIT").filter(|path| !path.is_empty()) {
        Some(chosen) => Some(PathBuf::from(chosen)),
        None => Git::find().ok()?.executable().map(Path::to_path_buf),
    }
}
