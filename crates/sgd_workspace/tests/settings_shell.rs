//! Port of `SpeedUpGitTests.cs` (what needs the shell), the shell-needing cases of `SettingsDialogTests.cs`
//! (`Repository_settings_open_once…`, the identities command, the editor launch) and `DiagnosticsTests.cs`
//! (`Copy_diagnostics…`, `DiagnosticsGitTests`): the real shell over a real checkout with the settings feature
//! attached (`ShellViewModel::attach_settings`), the settings commands and the header's hooks.
//!
//! Git's speed-ups are a recorder in most tests (the real ones start file monitor daemons); the one test that turns
//! them on for real stops the daemon it started. Authentication is not exercised against any transport: the clone
//! dialog's authentication fields are checked offline (a mode that does not fit the URL). Nothing here reaches a
//! network or the user's credentials. The GitHub accounts command is only checked for being registered and enabled:
//! running it would read the machine's Git Credential Manager.

mod common;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{App, AppContext as _, Entity, Task, TestAppContext};
use sgd_core::{CredentialStore, Git, GitSpeedUpResult, RepositoryLocation, StoredCredential};
use sgd_workspace::commands::{
    CommandHandler, CommandRegistry, repository_commands, settings_commands, workspace_commands,
};
use sgd_workspace::dialogs::{AnyDialog, DialogModel, DialogService, MessageDialog};
use sgd_workspace::header::{CloneDialog, RowTarget};
use sgd_workspace::operations::{OperationError, OperationOptions, OperationTracker};
use sgd_workspace::platform::fake_probe::FakeProbe;
use sgd_workspace::platform::{
    ClipboardService, EditorLauncher, FileFilter, FilePicker, OsFamily, OsInfo, PlatformServices, ShellLaunchError,
    ShellLauncher, ThemePreference, ThemeService, ToolDiscovery,
};
use sgd_workspace::selectors::RepositoryItem;
use sgd_workspace::settings::{
    AppSettings, AuthenticationMode, GitAuthentication, GitAuthenticationKind, GitIdentity, IdentitiesDialog, PathKeys,
    RecentRepository, RepositoryPreferences, RepositorySettingsDialog, SettingsDialog, SettingsFeature,
    SettingsLocation, SettingsStore, SpeedUpFeature, SpeedUpGit, WaitingWatch,
};
use sgd_workspace::shell::{SettingsOptions, ShellOptions, ShellViewModel, TitleBarViewModel};
use sgd_workspace::threading::ManualClock;
use sgd_workspace::workflow::WorkspaceController;

use common::{Sandbox, drain, git_executable, pump, run};

// ---------------------------------------------------------------------------------------------- fakes

/// Records what it was asked to open; the editor and shell launcher in one.
#[derive(Default)]
struct Launcher {
    calls: Mutex<Vec<String>>,
    /// Opening a page panics.
    panics: std::sync::atomic::AtomicBool,
}

impl Launcher {
    fn record(&self, call: String) -> Result<(), ShellLaunchError> {
        self.calls.lock().unwrap().push(call);
        Ok(())
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl ShellLauncher for Launcher {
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
        assert!(!self.panics.load(std::sync::atomic::Ordering::SeqCst), "the launcher broke");
        self.record(format!("uri {uri}"))
    }
}

impl EditorLauncher for Launcher {
    fn open_in_editor(&self, editor_path: Option<&str>, file: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("editor {} {file}", editor_path.unwrap_or("(default)")))
    }
}

#[derive(Default)]
struct Clipboard {
    copied: RefCell<Option<String>>,
}

impl ClipboardService for Clipboard {
    fn set_text(&self, text: &str, _cx: &mut App) -> anyhow::Result<()> {
        *self.copied.borrow_mut() = Some(text.to_string());
        Ok(())
    }
}

#[derive(Default)]
struct Files {
    folders: RefCell<VecDeque<Option<String>>>,
}

impl FilePicker for Files {
    fn pick_folder(&self, _title: &str, _start: Option<&str>, _cx: &mut App) -> Task<anyhow::Result<Option<String>>> {
        Task::ready(Ok(self.folders.borrow_mut().pop_front().flatten()))
    }

    fn pick_file(
        &self,
        _title: &str,
        _start: Option<&str>,
        _filters: &[FileFilter],
        _cx: &mut App,
    ) -> Task<anyhow::Result<Option<String>>> {
        Task::ready(Ok(None))
    }

    fn pick_save_file(
        &self,
        _title: &str,
        _suggested: Option<&str>,
        _start: Option<&str>,
        _filters: &[FileFilter],
        _cx: &mut App,
    ) -> Task<anyhow::Result<Option<String>>> {
        Task::ready(Ok(None))
    }
}

/// Records the speed-up calls instead of running Git. C#: `RecordingSpeedUpGit` (without the gate: a test's
/// background work cannot wait for the test thread).
#[derive(Default)]
struct Recorder {
    applied: Mutex<Vec<String>>,
    removed: Mutex<Vec<String>>,
    fail_in: Mutex<Option<String>>,
    waiting: AtomicUsize,
}

impl Recorder {
    fn applied(&self) -> Vec<String> {
        self.applied.lock().unwrap().clone()
    }

    fn removed(&self) -> Vec<String> {
        self.removed.lock().unwrap().clone()
    }

    fn directory(location: &RepositoryLocation) -> String {
        location.command_directory().to_string_lossy().into_owned()
    }
}

impl SpeedUpGit for Recorder {
    fn apply(&self, _git: &Git, location: &RepositoryLocation) -> anyhow::Result<GitSpeedUpResult> {
        let path = Self::directory(location);
        if self.fail_in.lock().unwrap().as_deref().is_some_and(|fail| PathKeys::same(Some(&path), Some(fail))) {
            anyhow::bail!("error: could not lock config file .git/config: File exists");
        }
        self.applied.lock().unwrap().push(path);
        Ok(GitSpeedUpResult { file_monitor: true, untracked_cache: true, submodules: 0 })
    }

    fn remove(&self, _git: &Git, location: &RepositoryLocation) -> anyhow::Result<()> {
        self.removed.lock().unwrap().push(Self::directory(location));
        Ok(())
    }

    fn writes_waiting_behind(&self, _git: &Git, _location: &RepositoryLocation) -> usize {
        self.waiting.load(Ordering::SeqCst)
    }
}

// ---------------------------------------------------------------------------------------------- the rig

/// C#: `HeaderHarness` with the settings feature: the real shell over real Git, the feature attached, the speed-up
/// calls recorded, throwaway settings.
struct Rig {
    shell: Entity<ShellViewModel>,
    controller: Entity<WorkspaceController>,
    operations: Entity<OperationTracker>,
    settings: Entity<SettingsStore>,
    commands: Entity<CommandRegistry>,
    dialogs: Entity<DialogService>,
    title: Entity<TitleBarViewModel>,
    feature: Rc<SettingsFeature>,
    files: Rc<Files>,
    launcher: Arc<Launcher>,
    clipboard: Rc<Clipboard>,
    recorder: Arc<Recorder>,
    _folder: Sandbox,
}

impl Rig {
    /// A shell that has not started: `configure` edits the settings first (the offer, the list). Git speed-ups are
    /// recorded.
    fn new(cx: &mut TestAppContext, configure: impl FnOnce(&mut AppSettings)) -> Rig {
        Self::with_git(cx, common::git(), configure)
    }

    /// Over the Git program, for the tests of Git's speed-ups (the file monitor and the untracked cache): the built-in
    /// engine uses neither, so the app offers, applies and reports them on the command route only.
    fn command(cx: &mut TestAppContext, configure: impl FnOnce(&mut AppSettings)) -> Rig {
        Self::with_git(cx, common::command_git(), configure)
    }

    fn with_git(cx: &mut TestAppContext, git: Git, configure: impl FnOnce(&mut AppSettings)) -> Rig {
        let folder = Sandbox::new("settings-shell");
        let mut settings = SettingsStore::new(SettingsLocation::new(folder.path(&["settings.json"])));
        settings.load();
        settings.update(|settings| {
            // Nothing is offered unless a test asks.
            settings.speed_up_git_offered = true;
            configure(settings);
        });
        let launcher = Arc::new(Launcher::default());
        let clipboard = Rc::new(Clipboard::default());
        let files = Rc::new(Files::default());
        let theme = cx.new(|_| ThemeService::new(ThemePreference::System, false));
        let platform = PlatformServices {
            shell: launcher.clone(),
            editor: launcher.clone(),
            clipboard: clipboard.clone(),
            files: files.clone(),
            theme,
            watcher: None,
        };
        let shell = cx.new(|cx| {
            ShellViewModel::new(
                ShellOptions {
                    git: git.clone(),
                    watcher: None,
                    settings,
                    comparisons: None,
                    os: OsInfo::current(),
                    clock: ManualClock::new(),
                },
                cx,
            )
        });
        let discovery = Arc::new(ToolDiscovery::new(Arc::new(FakeProbe::new(OsInfo::current()))));
        let feature = shell.update(cx, |shell, cx| {
            shell.attach_settings(
                SettingsOptions {
                    platform,
                    discovery,
                    running: sgd_workspace::settings::ReleaseVersion::parse("0.34.0"),
                    packaged: false,
                },
                cx,
            )
        });
        let recorder = Arc::new(Recorder::default());
        feature.speed_up().update(cx, |speed_up, _| speed_up.use_git_calls(recorder.clone()));
        let (controller, operations, settings, commands, dialogs, title) = shell.read_with(cx, |shell, _| {
            (
                shell.workspace().clone(),
                shell.operations().clone(),
                shell.settings().clone(),
                shell.commands().clone(),
                shell.dialogs().clone(),
                shell.title().clone(),
            )
        });
        Rig {
            shell,
            controller,
            operations,
            settings,
            commands,
            dialogs,
            title,
            feature,
            files,
            launcher,
            clipboard,
            recorder,
            _folder: folder,
        }
    }

    /// C#: `HeaderHarness.Open`: starts the shell on `path` and waits for it.
    fn start(&self, cx: &mut TestAppContext, path: Option<&Path>) {
        self.shell.update(cx, |shell, cx| shell.start(path, cx));
        if let Some(path) = path {
            self.wait_for_checkout(cx, path);
        }
        drain(cx, 50);
    }

    fn open(&self, cx: &mut TestAppContext, path: &Path) {
        self.controller.update(cx, |controller, cx| controller.open(path, cx));
        self.wait_for_checkout(cx, path);
    }

    fn wait_for_checkout(&self, cx: &mut TestAppContext, path: &Path) {
        let wanted = name_of(path);
        let opened = pump(cx, |cx| {
            self.controller.read_with(cx, |c, _| {
                c.session().is_some_and(|session| name_of(Path::new(&session.checkout_path())) == wanted)
                    && !c.is_opening()
            }) && self.title.read_with(cx, |title, cx| title.remotes(cx).is_some())
        });
        assert!(opened, "{} did not open: {:?}", path.display(), self.error_details(cx));
    }

    fn execute(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let registry = self.commands.clone();
        let window = cx.add_empty_window();
        window.update(|window, cx| CommandRegistry::execute(&registry, id, window, cx))
    }

    fn can_execute(&self, cx: &mut TestAppContext, id: &str) -> bool {
        self.commands.read_with(cx, |registry, cx| registry.can_execute(id, cx))
    }

    fn current_dialog(&self, cx: &mut TestAppContext) -> Option<AnyDialog> {
        self.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned())
    }

    fn dialog<D: DialogModel>(&self, cx: &mut TestAppContext) -> Entity<D> {
        let found = pump(cx, |cx| self.current_dialog(cx).and_then(|dialog| dialog.downcast::<D>()).is_some());
        assert!(found, "expected {}", std::any::type_name::<D>());
        self.current_dialog(cx).and_then(|dialog| dialog.downcast::<D>()).unwrap()
    }

    fn accept<D: DialogModel>(&self, cx: &mut TestAppContext, dialog: &Entity<D>) {
        let any = self.current_dialog(cx).expect("a dialog is open");
        assert_eq!(any.entity_id(), dialog.entity_id(), "another dialog is on top");
        let (can, error) = dialog.read_with(cx, |d, cx| (d.can_accept(cx), d.dialog().error.clone()));
        assert!(can, "the dialog cannot be accepted: {error:?}");
        cx.update(|cx| any.accept(cx));
        pump(cx, |cx| {
            dialog.read_with(cx, |d, _| d.dialog().is_closed() || (d.dialog().has_error() && !d.dialog().is_busy()))
        });
    }

    fn cancel<D: DialogModel>(&self, cx: &mut TestAppContext, dialog: &Entity<D>) {
        let any = self.current_dialog(cx).expect("a dialog is open");
        assert_eq!(any.entity_id(), dialog.entity_id());
        cx.update(|cx| any.cancel(cx));
        cx.run_until_parked();
    }

    fn notice(&self, cx: &mut TestAppContext) -> Option<String> {
        self.operations.read_with(cx, |o, _| o.notice().map(ToString::to_string))
    }

    fn notice_buttons(&self, cx: &mut TestAppContext) -> Vec<(String, Option<String>)> {
        self.operations.read_with(cx, |o, _| {
            o.notice_actions()
                .iter()
                .map(|action| (action.label.to_string(), action.tooltip.as_ref().map(ToString::to_string)))
                .collect()
        })
    }

    /// Presses a notice button (the status row's quiet buttons).
    fn press(&self, cx: &mut TestAppContext, label: &str) {
        let operations = self.operations.clone();
        let window = cx.add_empty_window();
        window.update(|window, cx| operations.update(cx, |tracker, cx| tracker.run_notice_action(label, window, cx)));
    }

    fn wait_notice(&self, cx: &mut TestAppContext, text: &str) {
        let reached = pump(cx, |cx| self.notice(cx).as_deref() == Some(text));
        assert!(reached, "notice {:?}, wanted {text:?}; error {:?}", self.notice(cx), self.error_details(cx));
    }

    fn error_details(&self, cx: &mut TestAppContext) -> String {
        self.operations.read_with(cx, |o, _| o.error().map(|e| e.details.clone()).unwrap_or_default())
    }

    fn current_settings(&self, cx: &mut TestAppContext) -> AppSettings {
        self.settings.read_with(cx, |store, _| store.current().clone())
    }

    fn update_settings(&self, cx: &mut TestAppContext, change: impl FnOnce(&mut AppSettings)) {
        self.settings.update(cx, |store, cx| store.update_in(cx, change));
    }

    fn common_directory(&self, cx: &mut TestAppContext) -> String {
        self.controller
            .read_with(cx, |c, _| c.session().unwrap().location.common_directory.to_string_lossy().into_owned())
    }
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

fn text_of(path: &Path) -> String {
    path.display().to_string()
}

fn recent(directory: &Path) -> RecentRepository {
    let text = text_of(directory);
    RecentRepository::new(text_of(&directory.join(".git")), text.clone(), text, None)
}

fn repository(sandbox: &Sandbox, name: &str) -> PathBuf {
    sandbox.repository(name, &[("README.md", &format!("# {name}\n"))])
}

/// The settings of the sandbox have an empty `credential.helper`, so that no test starts a real helper: saved sign-ins are off.
/// They count in `repo` again, with a name that no program has.
fn use_saved_sign_ins(repo: &Path) {
    run(repo, &["config", "credential.helper", "no-such-helper"]);
}

/// A bare origin with main, and the repository that published it.
fn published(sandbox: &Sandbox, name: &str) -> (PathBuf, PathBuf) {
    let source = repository(sandbox, name);
    let origin = sandbox.path(&[&format!("{name}-origin.git")]);
    run(&sandbox.root, &["init", "--bare", "--quiet", "--initial-branch=main", &text_of(&origin)]);
    run(&source, &["remote", "add", "origin", &text_of(&origin)]);
    run(&source, &["push", "--quiet", "-u", "origin", "main"]);
    (origin, source)
}

/// `git config --local --get key`, or `None` when it is not set.
fn local(directory: &Path, key: &str) -> Option<String> {
    let output = Command::new(git_executable())
        .args(["config", "--local", "--get", key])
        .current_dir(directory)
        .output()
        .expect("git runs");
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Stops the file monitor a real speed-up started, also when the test fails.
struct StopDaemon(PathBuf);

impl Drop for StopDaemon {
    fn drop(&mut self) {
        if self.0.is_dir() {
            let _ = Command::new(git_executable()).args(["fsmonitor--daemon", "stop"]).current_dir(&self.0).output();
        }
    }
}

// ---------------------------------------------------------------------------------------------- labels and defaults

#[test]
fn labels_and_hints_name_what_each_platform_turns_on() {
    assert_eq!(SpeedUpFeature::CHECK_LABEL, "Speed up Git for this repository");
    assert_eq!(SpeedUpFeature::SETTING_LABEL, "Speed up Git");
    let both = "Turns on Git's file monitor and untracked-files cache. Other Git tools use them too.";
    assert_eq!(SpeedUpFeature::hint(OsFamily::Windows), both);
    assert_eq!(SpeedUpFeature::hint(OsFamily::MacOs), both);
    assert_eq!(
        SpeedUpFeature::hint(OsFamily::Linux),
        "Turns on Git's untracked-files cache. Other Git tools use it too."
    );
}

#[gpui::test]
fn the_clone_checkbox_is_ticked_by_default_and_follows_the_last_answer(cx: &mut TestAppContext) {
    let rig = Rig::command(cx, |settings| settings.speed_up_git = None);
    rig.start(cx, None);
    let speed_up = rig.feature.speed_up().clone();
    assert!(speed_up.read_with(cx, |feature, cx| feature.default_choice(cx)));

    assert!(rig.execute(cx, repository_commands::CLONE));
    let dialog = rig.dialog::<CloneDialog>(cx);
    assert!(dialog.read_with(cx, |dialog, _| dialog.speed_up_checked()));
    rig.cancel(cx, &dialog);

    speed_up.update(cx, |feature, cx| feature.remember_choice(false, cx));
    assert!(!speed_up.read_with(cx, |feature, cx| feature.default_choice(cx)));
    assert_eq!(rig.current_settings(cx).speed_up_git, Some(false));
    assert!(rig.execute(cx, repository_commands::CLONE));
    let dialog = rig.dialog::<CloneDialog>(cx);
    assert!(!dialog.read_with(cx, |dialog, _| dialog.speed_up_checked()));
    rig.cancel(cx, &dialog);
}

// ---------------------------------------------------------------------------------------------- adding a repository

#[gpui::test]
fn add_existing_speeds_up_a_new_repository_with_undo_and_undo_turns_it_off_with_real_git(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("speed-real");
    let repo = repository(&sandbox, "added");
    let _stop = StopDaemon(repo.clone());
    let rig = Rig::command(cx, |settings| settings.speed_up_git = None);
    // Core's own calls: the one test that turns the speed-ups on for real.
    rig.feature
        .speed_up()
        .update(cx, |speed_up, _| speed_up.use_git_calls(Arc::new(sgd_workspace::settings::CoreSpeedUpGit)));
    rig.start(cx, None);
    rig.files.folders.borrow_mut().push_back(Some(text_of(&repo)));
    assert!(rig.execute(cx, repository_commands::ADD_EXISTING));
    rig.wait_for_checkout(cx, &repo);
    rig.wait_notice(cx, "Git speed-ups turned on for added");
    assert_eq!(local(&repo, "core.untrackedCache").as_deref(), Some("true"));
    assert_eq!(
        local(&repo, "core.fsmonitor").as_deref(),
        if cfg!(any(windows, target_os = "macos")) { Some("true") } else { None }
    );
    assert_eq!(
        rig.notice_buttons(cx),
        [("Undo".to_string(), Some("Turn Git's speed-ups off again for added".to_string()))]
    );

    rig.press(cx, "Undo");
    rig.wait_notice(cx, "Git speed-ups turned off for added");
    assert_eq!(local(&repo, "core.untrackedCache"), None);
    assert_eq!(local(&repo, "core.fsmonitor"), None);
    assert!(rig.notice_buttons(cx).is_empty());
    // Undo is an answer: the next add asks with the box unticked.
    assert_eq!(rig.current_settings(cx).speed_up_git, Some(false));
}

#[gpui::test]
fn add_existing_leaves_a_listed_repository_alone_and_follows_a_no(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("speed-listed");
    let listed = repository(&sandbox, "listed");
    let fresh = repository(&sandbox, "fresh");
    let rig = Rig::new(cx, |settings| settings.speed_up_git = None);
    rig.start(cx, Some(&listed));
    assert!(pump(cx, |cx| rig.settings.read_with(cx, |s, _| s.current().recent.len() == 1)));
    rig.open(cx, &fresh);

    // Already in the list: opening it again through Add existing changes nothing.
    rig.files.folders.borrow_mut().push_back(Some(text_of(&listed)));
    assert!(rig.execute(cx, repository_commands::ADD_EXISTING));
    rig.wait_for_checkout(cx, &listed);
    drain(cx, 300);
    assert!(rig.recorder.applied().is_empty());

    // A new one while the answer is no: nothing either.
    rig.update_settings(cx, |settings| settings.speed_up_git = Some(false));
    let other = repository(&sandbox, "other");
    rig.files.folders.borrow_mut().push_back(Some(text_of(&other)));
    assert!(rig.execute(cx, repository_commands::ADD_EXISTING));
    rig.wait_for_checkout(cx, &other);
    drain(cx, 300);
    assert!(rig.recorder.applied().is_empty());
}

#[gpui::test]
fn initialize_speeds_up_the_new_repository_silently_with_undo(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("speed-init");
    let folder = sandbox.path(&["seedling"]);
    std::fs::create_dir_all(&folder).unwrap();
    let rig = Rig::command(cx, |settings| settings.speed_up_git = None);
    rig.start(cx, None);
    rig.files.folders.borrow_mut().push_back(Some(text_of(&folder)));
    assert!(rig.execute(cx, repository_commands::INITIALIZE));
    rig.wait_for_checkout(cx, &folder);
    rig.wait_notice(cx, "Git speed-ups turned on for seedling");
    let applied = rig.recorder.applied();
    assert_eq!(applied.len(), 1);
    assert!(PathKeys::same(Some(&applied[0]), Some(&text_of(&folder))), "{applied:?}");
    let labels: Vec<String> = rig.notice_buttons(cx).into_iter().map(|(label, _)| label).collect();
    assert_eq!(labels, ["Undo"]);

    // Undo goes through the recorder too.
    rig.press(cx, "Undo");
    rig.wait_notice(cx, "Git speed-ups turned off for seedling");
    assert_eq!(rig.recorder.removed().len(), 1);
    assert_eq!(rig.current_settings(cx).speed_up_git, Some(false));
}

#[gpui::test]
fn clone_speeds_up_when_ticked_without_undo_and_unticked_remembers_no(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("speed-clone");
    let (origin, _) = published(&sandbox, "orchard");
    let parent = sandbox.path(&["clones"]);
    std::fs::create_dir_all(&parent).unwrap();
    let rig = Rig::command(cx, |settings| settings.speed_up_git = None);
    rig.start(cx, None);

    assert!(rig.execute(cx, repository_commands::CLONE));
    let dialog = rig.dialog::<CloneDialog>(cx);
    let (url, destination) = dialog.read_with(cx, |d, _| (d.url, d.destination));
    set_text(cx, &dialog, url, &text_of(&origin));
    set_text(cx, &dialog, destination, &text_of(&parent.join("ticked")));
    rig.accept(cx, &dialog);
    rig.wait_for_checkout(cx, &parent.join("ticked"));
    rig.wait_notice(cx, "Git speed-ups turned on for ticked");
    assert_eq!(rig.recorder.applied().len(), 1);
    assert!(rig.notice_buttons(cx).is_empty());
    assert_eq!(rig.current_settings(cx).speed_up_git, Some(true));

    assert!(rig.execute(cx, repository_commands::CLONE));
    let dialog = rig.dialog::<CloneDialog>(cx);
    assert!(dialog.read_with(cx, |d, _| d.speed_up_checked()));
    let (url, destination, speed_up) = dialog.read_with(cx, |d, _| (d.url, d.destination, d.speed_up));
    dialog.update(cx, |dialog, cx| {
        sgd_workspace::dialogs::form::edit(dialog, cx, |form| form.set_checked(speed_up, false));
    });
    set_text(cx, &dialog, url, &text_of(&origin));
    set_text(cx, &dialog, destination, &text_of(&parent.join("unticked")));
    rig.accept(cx, &dialog);
    rig.wait_for_checkout(cx, &parent.join("unticked"));
    drain(cx, 300);
    assert_eq!(rig.notice(cx).as_deref(), Some("Repository cloned"));
    assert_eq!(rig.recorder.applied().len(), 1);
    assert_eq!(rig.current_settings(cx).speed_up_git, Some(false));
}

fn set_text<D: sgd_workspace::dialogs::FormModel>(
    cx: &mut TestAppContext,
    dialog: &Entity<D>,
    field: sgd_workspace::dialogs::FieldId,
    text: &str,
) {
    dialog.update(cx, |dialog, cx| {
        sgd_workspace::dialogs::form::edit(dialog, cx, |form| form.set_text(field, text));
    });
}

// ---------------------------------------------------------------------------------------------- Repository settings

#[gpui::test]
fn repository_settings_open_once_apply_the_speed_up_and_remotes_need_a_checkout(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("repository-settings");
    let repo = repository(&sandbox, "tended");
    let rig = Rig::command(cx, |_| {});
    rig.start(cx, None);
    // "Add remote…" and Repository settings need a checkout.
    assert!(!rig.can_execute(cx, settings_commands::CONFIGURE_REMOTE));
    assert!(!rig.can_execute(cx, repository_commands::REPOSITORY_SETTINGS));
    rig.open(cx, &repo);
    assert!(rig.can_execute(cx, settings_commands::CONFIGURE_REMOTE));
    assert!(rig.can_execute(cx, repository_commands::REPOSITORY_SETTINGS));

    assert!(rig.execute(cx, repository_commands::REPOSITORY_SETTINGS));
    let dialog = rig.dialog::<RepositorySettingsDialog>(cx);
    // One at a time: both commands are off while it is open, and a second request does nothing.
    cx.run_until_parked();
    assert!(!rig.can_execute(cx, settings_commands::CONFIGURE_REMOTE));
    assert!(!rig.can_execute(cx, repository_commands::REPOSITORY_SETTINGS));
    assert!(cx.update(|cx| rig.feature.open_repository_settings(None, cx)).is_none());
    assert_eq!(rig.dialogs.read_with(cx, |dialogs, _| dialogs.pending()), 0);

    assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| dialog.can_change_speed_up())));
    assert!(!dialog.read_with(cx, |dialog, _| dialog.speed_up()));
    dialog.update(cx, |dialog, cx| dialog.set_speed_up(true, cx));
    rig.accept(cx, &dialog);
    rig.wait_notice(cx, "Git speed-ups turned on for tended");
    assert_eq!(rig.recorder.applied().len(), 1);
    assert!(rig.notice_buttons(cx).is_empty());
    // Closed: it can open again.
    assert!(rig.can_execute(cx, settings_commands::CONFIGURE_REMOTE));
}

/// The alias names the open repository in the chip and its tooltip as soon as it is saved, and again after a refresh and
/// when it is taken away. The checkout is the same one: nothing is read again for it.
#[gpui::test]
fn a_new_alias_names_the_open_repository_at_once(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("repository-settings-alias");
    let (repo, other) = (repository(&sandbox, "plain-name"), repository(&sandbox, "other"));
    let rig = Rig::with_git(cx, Git::native(Vec::new()), |_| {});
    rig.start(cx, None);
    rig.open(cx, &other);
    rig.open(cx, &repo);
    let named = |cx: &mut TestAppContext| {
        rig.title.read_with(cx, |title, _| {
            let tooltip = title.repository_tooltip().lines().next().unwrap_or_default().to_string();
            assert_eq!(title.repository_text().as_ref(), tooltip);
            tooltip
        })
    };
    assert_eq!(named(cx), "plain-name");

    assert!(rig.execute(cx, repository_commands::REPOSITORY_SETTINGS));
    let dialog = rig.dialog::<RepositorySettingsDialog>(cx);
    assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| !dialog.is_working())));
    dialog.update(cx, |dialog, cx| dialog.set_alias("Orchard", cx));
    rig.accept(cx, &dialog);
    cx.run_until_parked();
    assert_eq!(named(cx), "Orchard");
    rig.controller.update(cx, |controller, cx| controller.refresh(false, cx));
    drain(cx, 300);
    assert_eq!(named(cx), "Orchard", "a refresh keeps it");

    // Another repository's alias changes nothing here; this one's going away brings the folder's name back.
    let set = |cx: &mut TestAppContext, repository: &Path, alias: Option<&str>| {
        let common = repository.join(".git").to_string_lossy().into_owned();
        rig.settings.update(cx, |store, cx| {
            store.update_in(cx, |settings| assert!(RepositoryPreferences::set_alias(settings, &common, alias)))
        });
        cx.run_until_parked();
    };
    let before = rig.controller.read_with(cx, |c, _| (c.generation(), c.session().cloned().unwrap()));
    set(cx, &other, Some("Elsewhere"));
    assert_eq!(named(cx), "Orchard");
    set(cx, &repo, None);
    assert_eq!(named(cx), "plain-name");
    let after = rig.controller.read_with(cx, |c, _| (c.generation(), c.session().cloned().unwrap()));
    assert_eq!(before.0, after.0, "nothing was read again");
    assert!(std::rc::Rc::ptr_eq(&before.1, &after.1), "it is the same session");
}

/// With the built-in engine (no command route) Repository settings reads the remote, its URL and its website without a
/// Git program, and refuses nothing.
#[gpui::test]
fn repository_settings_read_a_remote_and_open_its_website_without_a_git_program(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("repository-settings-native");
    let repo = repository(&sandbox, "remoted");
    run(&repo, &["remote", "add", "origin", "https://user@git.example.com/team/remoted.git"]);
    let git = Git::native(Vec::new());
    let rig = Rig::with_git(cx, git.clone(), |_| {});
    rig.start(cx, None);
    rig.open(cx, &repo);
    assert!(rig.execute(cx, repository_commands::REPOSITORY_SETTINGS));
    let dialog = rig.dialog::<RepositorySettingsDialog>(cx);
    assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| dialog.remotes().iter().any(|r| r.name == "origin"))));
    let index = dialog.read_with(cx, |dialog, _| dialog.remotes().iter().position(|r| r.name == "origin").unwrap());
    dialog.update(cx, |dialog, cx| dialog.select_remote(index, cx));
    assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| !dialog.is_working())));
    assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| dialog.url() == "https://git.example.com/team/remoted.git")));
    // A panic in one of the dialog's jobs is an error in the dialog, and the app goes on.
    rig.launcher.panics.store(true, std::sync::atomic::Ordering::SeqCst);
    dialog.update(cx, |dialog, cx| dialog.open_website(cx));
    assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| dialog.status_is_error() && !dialog.is_working())));
    let said = dialog.read_with(cx, |dialog, _| dialog.status().unwrap_or_default().to_string());
    assert!(said.starts_with("An internal error stopped this"), "{said}");
    rig.launcher.panics.store(false, std::sync::atomic::Ordering::SeqCst);
    dialog.update(cx, |dialog, cx| dialog.open_website(cx));
    assert!(
        pump(cx, |_| rig.launcher.calls().iter().any(|call| call.starts_with("uri "))),
        "{:?}",
        rig.launcher.calls()
    );
    assert!(rig.launcher.calls().contains(&"uri https://git.example.com/team/remoted".to_string()));
    rig.cancel(cx, &dialog);
    assert_eq!(git.cli_attempts(), Vec::<String>::new());
}

/// Under the built-in engine Repository settings shows "Refresh from file changes" in place of Speed up Git (on until
/// turned off, saved per repository), and a line about Git's own speed-ups an earlier version left on, whose Turn off
/// removes them from the repository's configuration without a Git program (design note `speedup-native`, 4).
#[gpui::test]
fn repository_settings_turn_off_refresh_from_file_changes_and_git_s_own_file_monitor(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("repository-settings-refresh");
    let repo = repository(&sandbox, "watched");
    run(&repo, &["config", "core.fsmonitor", "true"]);
    run(&repo, &["config", "core.untrackedCache", "true"]);
    let git = Git::native(Vec::new());
    let rig = Rig::with_git(cx, git.clone(), |_| {});
    rig.start(cx, None);
    rig.open(cx, &repo);
    let common = rig.common_directory(cx);
    assert!(rig.execute(cx, repository_commands::REPOSITORY_SETTINGS));
    let dialog = rig.dialog::<RepositorySettingsDialog>(cx);
    dialog.read_with(cx, |dialog, _| {
        assert!(dialog.refresh_offered() && !dialog.speed_up_offered());
        assert!(dialog.refresh_from_changes() && dialog.can_change_refresh(), "on until turned off");
    });
    assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| dialog.can_turn_off_git_speed_ups())));
    assert_eq!(
        dialog.read_with(cx, |dialog, _| dialog.git_speed_ups_line()),
        Some("Git's own file monitor is on for this repository.")
    );
    dialog.update(cx, |dialog, cx| dialog.turn_off_git_speed_ups(cx));
    rig.wait_notice(cx, "Git's own speed-ups turned off");
    assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| dialog.git_speed_ups_line().is_none())));
    let config = std::fs::read_to_string(repo.join(".git").join("config")).unwrap();
    assert!(!config.contains("fsmonitor") && !config.contains("untrackedCache"), "{config}");
    dialog.update(cx, |dialog, cx| dialog.set_refresh_from_changes(false, cx));
    rig.accept(cx, &dialog);
    assert!(!RepositoryPreferences::refreshes_from_file_changes(&rig.current_settings(cx), &common));
    // Opened again, the box shows what was saved; ticked and saved again, the repository is off the list.
    assert!(rig.execute(cx, repository_commands::REPOSITORY_SETTINGS));
    let dialog = rig.dialog::<RepositorySettingsDialog>(cx);
    assert!(!dialog.read_with(cx, |dialog, _| dialog.refresh_from_changes()));
    assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| !dialog.is_working())));
    dialog.update(cx, |dialog, cx| dialog.set_refresh_from_changes(true, cx));
    rig.accept(cx, &dialog);
    assert!(rig.current_settings(cx).refresh_from_file_changes_off.is_empty());
    assert_eq!(git.cli_attempts(), Vec::<String>::new());
}

/// A password store in memory, by name: (name, account).
#[derive(Debug, Default)]
struct Entries {
    saved: Mutex<Vec<(String, String)>>,
    locked: std::sync::atomic::AtomicBool,
    reads: AtomicUsize,
}

impl CredentialStore for Entries {
    fn find(&self, _: &str) -> Result<Option<StoredCredential>, String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    }

    fn names(&self, _: &str) -> Result<Vec<(String, String)>, String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.saved.lock().unwrap().clone())
    }

    fn read(&self, _: &str, _: &str) -> Result<Option<StoredCredential>, String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    }

    fn writable(&self) -> bool {
        true
    }

    fn erase(&self, service: &str, user: &str) -> Result<(), String> {
        if self.locked.load(Ordering::SeqCst) {
            return Err("the store is locked".to_string());
        }
        self.saved.lock().unwrap().retain(|(name, account)| name != service || account != user);
        Ok(())
    }
}

/// Repository settings keeps the sign-in of a repository apart: the box writes the repository's configuration when saved,
/// opening the page asks the password store nothing, and the sign-in goes by "Forget sign-in", by unticking, and with
/// the address it was for.
#[gpui::test]
fn repository_settings_keep_a_sign_in_for_one_repository(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("repository-own-sign-in");
    let repo = repository(&sandbox, "apart");
    run(&repo, &["remote", "add", "origin", "https://ann@git.example.com/team/apart.git"]);
    use_saved_sign_ins(&repo);
    let store = Arc::new(Entries::default());
    let entry = |path: &str| (format!("https://ann@git.example.com/team/{path}"), "ann".to_string());
    let saved = |path: &str| *store.saved.lock().unwrap() = vec![entry(path)];
    let git = Git::native(Vec::new());
    git.set_credential_store(store.clone());
    let rig = Rig::with_git(cx, git.clone(), |_| {});
    rig.start(cx, None);
    rig.open(cx, &repo);
    let config = || std::fs::read_to_string(repo.join(".git").join("config")).unwrap();
    let open = |cx: &mut TestAppContext| {
        assert!(rig.execute(cx, repository_commands::REPOSITORY_SETTINGS));
        let dialog = rig.dialog::<RepositorySettingsDialog>(cx);
        assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| dialog.is_ready() && !dialog.is_working())));
        dialog
    };

    let dialog = open(cx);
    dialog.read_with(cx, |dialog, cx| {
        assert!(dialog.offers_own_sign_in(cx) && !dialog.own_sign_in() && !dialog.shows_forget_sign_in());
        assert_eq!(
            dialog.own_sign_in_hint(cx),
            "It uses the sign-in saved for git.example.com, like your other repositories."
        );
    });
    dialog.update(cx, |dialog, cx| dialog.set_own_sign_in(true, cx));
    let hint = dialog.read_with(cx, |dialog, cx| dialog.own_sign_in_hint(cx));
    assert!(hint.starts_with("Kept in "), "{hint}");
    assert!(hint.contains(" for git.example.com/team/apart.git. "), "{hint}");
    assert!(hint.ends_with("large files on git.example.com use it. Other repositories don't."), "{hint}");
    assert!(!config().contains("useHttpPath"), "nothing before Save");
    rig.accept(cx, &dialog);
    assert!(config().contains("useHttpPath = true"), "{}", config());

    // "Forget sign-in" at once.
    saved("apart.git");
    let dialog = open(cx);
    assert!(dialog.read_with(cx, |dialog, _| dialog.own_sign_in() && dialog.shows_forget_sign_in()));
    assert_eq!(store.reads.load(Ordering::SeqCst), 0, "opening the page asks the store nothing");
    dialog.update(cx, |dialog, cx| dialog.forget_sign_in(cx));
    assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| !dialog.is_working())));
    assert_eq!(
        dialog.read_with(cx, |dialog, _| dialog.status().map(str::to_string)).as_deref(),
        Some("Forgotten. The app asks again when the server wants a sign-in.")
    );
    assert!(store.saved.lock().unwrap().is_empty());
    rig.cancel(cx, &dialog);

    // Unticked while the store keeps the sign-in: nothing changes, the address neither.
    saved("apart.git");
    store.locked.store(true, Ordering::SeqCst);
    let dialog = open(cx);
    dialog.update(cx, |dialog, cx| {
        dialog.set_own_sign_in(false, cx);
        dialog.set_url("https://ann@git.example.com/team/moved.git", cx);
    });
    rig.accept(cx, &dialog);
    let error = dialog.read_with(cx, |dialog, _| dialog.dialog().error.clone()).expect("an error");
    assert_eq!(
        error.to_string(),
        "The sign-in could not be removed: the store is locked. The repository's settings were not changed."
    );
    assert!(config().contains("useHttpPath = true") && config().contains("/team/apart.git"), "{}", config());
    rig.cancel(cx, &dialog);
    store.locked.store(false, Ordering::SeqCst);

    // Another address while kept apart: the former one's sign-in goes with the save.
    let dialog = open(cx);
    dialog.update(cx, |dialog, cx| dialog.set_url("https://ann@git.example.com/team/moved.git", cx));
    rig.accept(cx, &dialog);
    assert!(config().contains("/team/moved.git") && config().contains("useHttpPath = true"), "{}", config());
    assert!(store.saved.lock().unwrap().is_empty(), "{:?}", store.saved);

    // Unticked and saved.
    saved("moved.git");
    let dialog = open(cx);
    dialog.update(cx, |dialog, cx| dialog.set_own_sign_in(false, cx));
    rig.accept(cx, &dialog);
    assert!(!config().contains("useHttpPath = true"), "{}", config());
    assert!(store.saved.lock().unwrap().is_empty(), "{:?}", store.saved);
    assert_eq!(git.cli_attempts(), Vec::<String>::new());
}

/// Where the Git settings switch saved sign-ins off (an empty `credential.helper`), the page doesn't promise the server's saved
/// sign-in, and says beside the two choices that count more that the sign-in saved for them is used all the same.
#[gpui::test]
fn repository_settings_say_which_saved_sign_in_counts_when_the_helpers_are_off(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("repository-helpers-off");
    let repo = repository(&sandbox, "off");
    run(&repo, &["remote", "add", "origin", "https://ann@git.example.com/team/off.git"]);
    use_saved_sign_ins(&repo);
    let store = Arc::new(Entries::default());
    let git = Git::native(Vec::new());
    git.set_credential_store(store.clone());
    let rig = Rig::with_git(cx, git.clone(), |_| {});
    rig.start(cx, None);
    rig.open(cx, &repo);
    let open = |cx: &mut TestAppContext| {
        assert!(rig.execute(cx, repository_commands::REPOSITORY_SETTINGS));
        let dialog = rig.dialog::<RepositorySettingsDialog>(cx);
        assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| dialog.is_ready() && !dialog.is_working())));
        dialog
    };
    let choose = |cx: &mut TestAppContext, dialog: &Entity<RepositorySettingsDialog>, mode| {
        let fields = dialog.read_with(cx, |dialog, _| dialog.authentication().clone());
        fields.update(cx, |fields, cx| fields.set_mode(mode, cx));
    };
    let shown = |cx: &mut TestAppContext, dialog: &Entity<RepositorySettingsDialog>| {
        dialog.read_with(cx, |dialog, cx| (dialog.account_hint(cx), dialog.own_sign_in_hint(cx)))
    };
    let automatic = |cx: &mut TestAppContext, dialog: &Entity<RepositorySettingsDialog>| {
        dialog.read_with(cx, |dialog, cx| dialog.authentication().read(cx).mode_description())
    };
    const NO_PROMISE: &str =
        "Uses your SSH configuration, your SSH agent and default keys. Asks when it needs something.";
    let usual = (
        "Stored as the user name in the remote URL. The app uses the sign-in saved for this account. No password is stored.",
        "It uses the sign-in saved for git.example.com, like your other repositories.".to_string(),
    );
    let asks = (
        "Stored as the user name in the remote URL. No password is stored.",
        "Your Git settings switch saved sign-ins off for this address (an empty credential.helper), so the app asks for the sign-in and keeps it until it closes.".to_string(),
    );

    // The helpers are on: the same as ever, whatever is chosen.
    let dialog = open(cx);
    assert_eq!(shown(cx, &dialog), usual);
    assert_eq!(automatic(cx, &dialog), AuthenticationMode::GIT_DEFAULTS.description);
    choose(cx, &dialog, AuthenticationMode::HTTPS_GCM);
    assert_eq!(shown(cx, &dialog), usual);
    rig.cancel(cx, &dialog);

    run(&repo, &["config", "credential.https://git.example.com.helper", ""]);
    let dialog = open(cx);
    assert_eq!(shown(cx, &dialog), asks, "a name in the address alone chooses nothing");
    assert_eq!(automatic(cx, &dialog), NO_PROMISE);
    choose(cx, &dialog, AuthenticationMode::HTTPS_GCM);
    let (account, own) = shown(cx, &dialog);
    assert!(
        account.ends_with(
            "The sign-in saved for this account is used here even when your Git settings switch saved sign-ins off (an empty credential.helper)."
        ),
        "{account}"
    );
    assert_eq!(own, "It uses the sign-in saved for the account above.");
    assert_eq!(automatic(cx, &dialog), AuthenticationMode::HTTPS_GCM.description);
    dialog.update(cx, |dialog, cx| dialog.set_own_sign_in(true, cx));
    assert_eq!(shown(cx, &dialog).0, asks.0, "its own one counts then");
    dialog.update(cx, |dialog, cx| dialog.set_own_sign_in(false, cx));
    dialog.update(cx, |dialog, cx| dialog.set_account(" ", cx));
    assert_eq!(shown(cx, &dialog), asks, "no account is named");
    dialog.update(cx, |dialog, cx| dialog.set_own_sign_in(true, cx));
    let (account, own) = shown(cx, &dialog);
    assert_eq!(account, asks.0);
    assert!(own.starts_with("Kept in "), "{own}");
    assert!(
        own.ends_with(
            "It is used here even when your Git settings switch saved sign-ins off (an empty credential.helper)."
        ),
        "{own}"
    );
    // (another address, for which the settings were not read)
    dialog.update(cx, |dialog, cx| {
        dialog.set_own_sign_in(false, cx);
        dialog.set_url("https://other.example.com/team/off.git", cx);
    });
    assert_eq!(shown(cx, &dialog).1, "It uses the sign-in saved for other.example.com, like your other repositories.");
    choose(cx, &dialog, AuthenticationMode::GIT_DEFAULTS);
    assert_eq!(automatic(cx, &dialog), AuthenticationMode::GIT_DEFAULTS.description);
    dialog.update(cx, |dialog, cx| dialog.set_url("https://git.example.com/team/off.git", cx));
    assert_eq!(automatic(cx, &dialog), NO_PROMISE);
    dialog.update(cx, |dialog, cx| dialog.set_own_sign_in(true, cx));
    assert_eq!(automatic(cx, &dialog), AuthenticationMode::GIT_DEFAULTS.description);
    rig.cancel(cx, &dialog);
    assert_eq!(store.reads.load(Ordering::SeqCst), 0, "the page asks the store nothing");
}

/// An address without encryption has no field for the account. The one it names, which a clone can have written, stays when
/// something else is saved.
#[gpui::test]
fn repository_settings_keep_the_account_of_an_http_address(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("repository-http-account");
    let repo = repository(&sandbox, "named");
    let address = "http://bob@git.example.com/team/named.git";
    run(&repo, &["remote", "add", "origin", address]);
    run(&repo, &["config", "credential.http://git.example.com.useHttpPath", "true"]);
    let store = Arc::new(Entries::default());
    let entry = ("http://bob@git.example.com/team/named.git".to_string(), "bob".to_string());
    *store.saved.lock().unwrap() = vec![entry.clone()];
    let git = Git::native(Vec::new());
    git.set_credential_store(store.clone());
    let rig = Rig::with_git(cx, git.clone(), |_| {});
    rig.start(cx, None);
    rig.open(cx, &repo);
    let config = || std::fs::read_to_string(repo.join(".git").join("config")).unwrap();
    let open = |cx: &mut TestAppContext| {
        assert!(rig.execute(cx, repository_commands::REPOSITORY_SETTINGS));
        let dialog = rig.dialog::<RepositorySettingsDialog>(cx);
        assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| dialog.is_ready() && !dialog.is_working())));
        dialog
    };
    let before = config();
    let dialog = open(cx);
    assert!(dialog.read_with(cx, |dialog, cx| dialog.offers_own_sign_in(cx) && dialog.own_sign_in()));
    rig.accept(cx, &dialog);
    assert_eq!(config(), before);
    assert_eq!(store.saved.lock().unwrap().clone(), [entry]);

    let dialog = open(cx);
    dialog.update(cx, |dialog, cx| dialog.set_own_sign_in(false, cx));
    rig.accept(cx, &dialog);
    assert!(config().contains(&format!("url = {address}")) && !config().contains("useHttpPath"), "{}", config());
    assert!(store.saved.lock().unwrap().is_empty());
}

#[gpui::test]
fn saving_repository_settings_rereads_the_remotes_and_refreshes_the_idle_checkout(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("repository-saved");
    let repo = repository(&sandbox, "remoted");
    let rig = Rig::new(cx, |_| {});
    rig.start(cx, None);
    rig.open(cx, &repo);
    assert_eq!(rig.title.read_with(cx, |title, cx| title.remotes(cx).map(|remotes| remotes.len())), Some(0));
    run(&repo, &["remote", "add", "origin", "https://git.example.com/team/remoted.git"]);
    let common = rig.common_directory(cx);
    let generation = rig.controller.read_with(cx, |c, _| c.generation());
    cx.update(|cx| rig.feature.host().shell.repository_saved(&common, cx));
    assert!(pump(cx, |cx| {
        rig.title.read_with(cx, |title, cx| title.remotes(cx).is_some_and(|remotes| remotes.len() == 1))
    }));
    assert!(pump(cx, |cx| rig.controller.read_with(cx, |c, _| c.generation() > generation && !c.is_opening())));

    // Another repository: nothing is read.
    let before = rig.controller.read_with(cx, |c, _| c.generation());
    cx.update(|cx| rig.feature.host().shell.repository_saved(&text_of(&sandbox.path(&["elsewhere", ".git"])), cx));
    drain(cx, 200);
    assert_eq!(rig.controller.read_with(cx, |c, _| c.generation()), before);
}

#[gpui::test]
fn a_repository_that_is_not_open_opens_its_settings_from_the_flyout_row(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("row-settings");
    let listed = repository(&sandbox, "listed");
    let other = repository(&sandbox, "other");
    let rig = Rig::new(cx, |settings| settings.recent.push(recent(&other)));
    rig.start(cx, None);
    rig.open(cx, &listed);
    let item = RepositoryItem::new(recent(&other), false, Some(text_of(&other)), false, None);
    let actions = rig.title.read_with(cx, |title, _| title.actions().cloned()).expect("attached");
    assert!(actions.update(cx, |actions, cx| actions.run_row_action(
        repository_commands::REPOSITORY_SETTINGS,
        RowTarget::Repository(Arc::new(item)),
        cx
    )));
    let dialog = rig.dialog::<RepositorySettingsDialog>(cx);
    assert_eq!(
        dialog.read_with(cx, |dialog, _| dialog.entry().main_path.clone()),
        text_of(&other),
        "the row's repository, not the open one"
    );
    rig.cancel(cx, &dialog);
}

// ---------------------------------------------------------------------------------------------- Settings and identities

#[gpui::test]
fn the_settings_command_opens_the_dialog_once_and_the_identities_command_saves_at_once(cx: &mut TestAppContext) {
    let rig = Rig::new(cx, |_| {});
    rig.start(cx, None);
    assert!(rig.can_execute(cx, settings_commands::OPEN_SETTINGS));
    assert!(rig.execute(cx, settings_commands::OPEN_SETTINGS));
    let settings = rig.dialog::<SettingsDialog>(cx);
    cx.run_until_parked();
    // Disabled while a dialog is open.
    assert!(!rig.can_execute(cx, settings_commands::OPEN_SETTINGS));
    assert!(!rig.execute(cx, settings_commands::OPEN_SETTINGS));
    rig.cancel(cx, &settings);
    assert!(rig.can_execute(cx, settings_commands::OPEN_SETTINGS));

    // The identities command is its own save and cancel unit: Save writes the profiles at once.
    assert!(rig.execute(cx, settings_commands::EDIT_IDENTITIES));
    let identities = rig.dialog::<IdentitiesDialog>(cx);
    assert!(!identities.read_with(cx, |dialog, _| dialog.is_deferred()));
    identities.update(cx, |dialog, _| {
        dialog
            .editor
            .add(&GitIdentity { name: "Mira Okafor".into(), email: "mira@example.com".into() })
            .expect("a complete identity");
    });
    rig.accept(cx, &identities);
    drain(cx, 50);
    let profiles = rig.current_settings(cx).author_profiles;
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].email, "mira@example.com");

    // GitHub accounts: registered and enabled (running it would read the machine's credential manager).
    assert!(rig.can_execute(cx, settings_commands::GITHUB_ACCOUNTS));
}

#[gpui::test]
fn the_settings_commands_are_registered_with_their_labels(cx: &mut TestAppContext) {
    let rig = Rig::new(cx, |_| {});
    let label = |id: &str, cx: &mut TestAppContext| {
        rig.commands.read_with(cx, |registry, _| registry.get(id).map(|c| (c.label().to_string(), c.is_implemented())))
    };
    assert_eq!(label(settings_commands::OPEN_SETTINGS, cx), Some(("Settings".into(), true)));
    assert_eq!(label(settings_commands::EDIT_IDENTITIES, cx), Some(("Edit identities…".into(), true)));
    assert_eq!(label(settings_commands::GITHUB_ACCOUNTS, cx), Some(("GitHub accounts…".into(), true)));
    assert_eq!(label(settings_commands::CONFIGURE_REMOTE, cx), Some(("Add remote…".into(), true)));
    assert_eq!(label(settings_commands::COPY_DIAGNOSTICS, cx), Some(("Copy diagnostics".into(), true)));
    assert_eq!(label(repository_commands::REPOSITORY_SETTINGS, cx), Some(("Repository settings".into(), true)));
}

#[gpui::test]
fn a_trust_removal_is_applied_on_save_and_dropped_on_cancel(cx: &mut TestAppContext) {
    let rig = Rig::new(cx, |settings| {
        settings.approve_windows_sign_in("https://tfs.example.com");
        settings.trust_server("git.example.com", 8443, "AB:CD");
        settings.trust_server("other.example.com", 443, "EF:01");
    });
    rig.start(cx, None);
    // The engine the sign-in dialogs answer to: a fake that records what Settings takes back (B1).
    let engine = Arc::new(sgd_workspace::signin::FakeEngine::new(true));
    let handed = engine.clone();
    rig.feature
        .host()
        .set_sign_in_engine(Rc::new(move |_| handed.clone() as Arc<dyn sgd_workspace::signin::SignInEngine>));
    // Cancel keeps both removals unapplied.
    assert!(rig.execute(cx, settings_commands::OPEN_SETTINGS));
    let settings = rig.dialog::<SettingsDialog>(cx);
    let rows = settings.read_with(cx, |dialog, cx| dialog.trust_rows(cx));
    assert_eq!(
        rows.iter().map(|row| row.title.as_str()).collect::<Vec<_>>(),
        ["https://tfs.example.com", "git.example.com:8443", "other.example.com"]
    );
    // The texts speak of a Windows account only where there is one.
    let hint = settings.read_with(cx, |dialog, _| dialog.trust_hint());
    assert_eq!(hint.contains("Windows"), cfg!(windows), "{hint}");
    let approved = if cfg!(windows) { "Signs in with your Windows account" } else { "used on Windows only" };
    assert!(rows[0].detail.contains(approved), "{}", rows[0].detail);
    settings.update(cx, |dialog, cx| dialog.remove_trust(&rows[0], cx));
    settings.update(cx, |dialog, cx| dialog.remove_trust(&rows[1], cx));
    assert_eq!(settings.read_with(cx, |dialog, cx| dialog.trust_rows(cx).len()), 1);
    rig.cancel(cx, &settings);
    let kept = rig.current_settings(cx);
    assert_eq!(kept.windows_sign_in_hosts, ["https://tfs.example.com"]);
    assert_eq!(kept.trusted_servers.len(), 2);
    assert!(engine.forgotten().is_empty(), "Cancel takes nothing back from the running engine either");
    // Save applies them, and the one not removed stays.
    assert!(rig.execute(cx, settings_commands::OPEN_SETTINGS));
    let settings = rig.dialog::<SettingsDialog>(cx);
    let rows = settings.read_with(cx, |dialog, cx| dialog.trust_rows(cx));
    settings.update(cx, |dialog, cx| dialog.remove_trust(&rows[0], cx));
    settings.update(cx, |dialog, cx| dialog.remove_trust(&rows[1], cx));
    rig.accept(cx, &settings);
    let saved = rig.current_settings(cx);
    assert!(saved.windows_sign_in_hosts.is_empty());
    assert_eq!(saved.trusted_servers.len(), 1);
    assert_eq!(saved.trusted_servers[0].host, "other.example.com");
    // B1: Save also takes the approval and the certificate back in the running app, not only in the file
    let mut forgotten = engine.forgotten();
    forgotten.sort();
    assert_eq!(forgotten, ["certificate:git.example.com:8443", "windows:https://tfs.example.com"]);
}

#[gpui::test]
fn the_editor_chosen_in_settings_opens_files_else_the_default(cx: &mut TestAppContext) {
    let rig = Rig::new(cx, |_| {});
    let default = cx.update(|cx| rig.feature.open_in_editor("a.txt", cx));
    cx.run_until_parked();
    drop(default);
    rig.update_settings(cx, |settings| settings.editor_path = Some("/opt/ed/edit".into()));
    let chosen = cx.update(|cx| rig.feature.open_in_editor("b.txt", cx));
    cx.run_until_parked();
    drop(chosen);
    assert_eq!(rig.launcher.calls(), ["editor (default) a.txt", "editor /opt/ed/edit b.txt"]);
}

/// A folder whose Git is a tripwire: running it leaves `ran.txt` behind. Returns the saved path (an old `GitPath`) and
/// the marker.
fn tripwire(sandbox: &Sandbox) -> (String, PathBuf) {
    let folder = sandbox.path(&["old-git", "cmd"]);
    std::fs::create_dir_all(&folder).unwrap();
    let marker = sandbox.path(&["old-git", "ran.txt"]);
    let (name, text) = if cfg!(windows) {
        ("git.cmd", format!("@echo ran> \"{}\"\r\n@echo git version 9.9.9\r\n", marker.display()))
    } else {
        ("git", format!("#!/bin/sh\necho ran > '{}'\necho git version 9.9.9\n", marker.display()))
    };
    let script = folder.join(name);
    std::fs::write(&script, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    (script.display().to_string(), marker)
}

#[gpui::test]
fn a_git_path_saved_by_an_earlier_version_is_never_run_and_is_written_back_unchanged(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("old-git-path");
    let (saved, marker) = tripwire(&sandbox);
    let repo = repository(&sandbox, "orchard");
    let git = Git::native(Vec::new());
    let rig = Rig::with_git(cx, git.clone(), |settings| settings.git_path = Some(saved.clone()));
    rig.start(cx, None);
    assert_eq!(git.cli_attempts(), Vec::<String>::new(), "starting with an old saved Git path asks for nothing");
    rig.open(cx, &repo);
    drain(cx, 100);
    let attempts_after_open = git.cli_attempts();
    // Idle for 5 s of simulated time, past the 2 s prewarm: nothing more is asked for.
    drain(cx, 5000);
    assert_eq!(git.cli_attempts(), attempts_after_open, "the idle shell asked for a Git program");
    // Settings opens, Copy diagnostics copies, and the old path is still there, unrun and unchanged.
    assert!(rig.execute(cx, settings_commands::OPEN_SETTINGS));
    let settings = rig.dialog::<SettingsDialog>(cx);
    assert!(rig.execute(cx, settings_commands::COPY_DIAGNOSTICS));
    assert!(pump(cx, |_| rig.clipboard.copied.borrow().is_some()));
    rig.accept(cx, &settings);
    // An edit that is saved leaves the old GitPath in the file exactly as it was (it is not dropped).
    assert_eq!(rig.current_settings(cx).git_path.as_deref(), Some(saved.as_str()));
    assert!(!marker.exists(), "the saved Git was started");
    // With a checkout open, Copy diagnostics reads the inventory in-process and asks for nothing: no version, no
    // discovery, no `rev-parse`, no `worktree`, `remote` or `for-each-ref`.
    let later = git.cli_attempts();
    let added: Vec<&String> = later[attempts_after_open.len()..].iter().collect();
    assert!(added.is_empty(), "Settings and Copy diagnostics asked for {added:?}");
}

// ---------------------------------------------------------------------------------------------- Copy diagnostics

#[gpui::test]
fn copy_diagnostics_without_a_repository_says_none_is_open_and_says_so_in_the_status_row(cx: &mut TestAppContext) {
    let git = Git::native(Vec::new());
    let rig = Rig::with_git(cx, git.clone(), |_| {});
    rig.start(cx, None);
    let text = pump_task(cx, |cx| rig.feature.collect_diagnostics(cx));
    assert!(text.starts_with("Simple Git Desktop "), "{text}");
    assert!(text.contains(&format!("\nGit engine: {}\n", sgd_core::engine_description())), "{text}");
    assert!(text.contains("\nGit engine: built-in (libgit2 "), "{text}");
    assert!(!text.contains("Git path"), "{text}");
    assert_eq!(git.cli_attempts(), Vec::<String>::new());
    assert!(text.ends_with("\nRepository: none open\n"), "{text}");

    assert!(rig.execute(cx, settings_commands::OPEN_SETTINGS));
    let settings = rig.dialog::<SettingsDialog>(cx);
    assert!(rig.can_execute(cx, settings_commands::COPY_DIAGNOSTICS));
    assert!(rig.execute(cx, settings_commands::COPY_DIAGNOSTICS));
    assert!(pump(cx, |_| rig.clipboard.copied.borrow().is_some()));
    rig.wait_notice(cx, "Diagnostics copied. Paste them into your bug report.");
    assert_eq!(git.cli_attempts(), Vec::<String>::new(), "Settings and Copy diagnostics ask for no Git program");
    assert!(!rig.operations.read_with(cx, |o, _| o.has_error()));
    assert_eq!(
        settings.read_with(cx, |dialog, _| dialog.diagnostics_hint().to_string()),
        SettingsDialog::DIAGNOSTICS_COPIED_TEXT
    );
    rig.cancel(cx, &settings);
}

#[gpui::test]
fn copy_diagnostics_reports_counts_and_never_names_the_user_or_the_repository(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("diagnostics");
    let checkout = repository(&sandbox, "orchard-secret");
    run(&checkout, &["remote", "add", "origin", "https://git.example.com/mira-okafor/orchard-secret.git"]);
    run(&checkout, &["config", "user.name", "Mira Okafor"]);
    run(&checkout, &["config", "user.email", "mira.okafor@example.com"]);
    run(&checkout, &["switch", "--quiet", "-c", "feature/hidden-branch-name"]);
    run(&checkout, &["config", "core.untrackedCache", "true"]);
    let linked = sandbox.path(&["orchard-secret-linked"]);
    run(&checkout, &["worktree", "add", "--quiet", "-b", "other-secret-branch", &text_of(&linked)]);

    let rig = Rig::with_git(cx, Git::native(Vec::new()), |_| {});
    rig.start(cx, None);
    rig.open(cx, &checkout);
    assert!(rig.execute(cx, settings_commands::COPY_DIAGNOSTICS));
    assert!(pump(cx, |_| rig.clipboard.copied.borrow().is_some()), "nothing was copied");
    let text = rig.clipboard.copied.borrow().clone().unwrap();

    assert!(text.starts_with("Simple Git Desktop "), "{text}");
    assert!(text.contains("\nGit engine: built-in (libgit2 "), "{text}");
    assert!(
        text.contains("\nRepository: open\n  Worktrees: 2\n  Submodules (initialized): 0\n  Remotes: 1\n"),
        "{text}"
    );
    // (what the built-in engine does, whatever the configuration says)
    assert!(text.contains("\n  core.fsmonitor: off\n"), "{text}");
    assert!(text.contains("\n  core.untrackedCache: off (on in the configuration, not used here)\n"), "{text}");
    assert_eq!(rig.notice(cx).as_deref(), Some("Diagnostics copied. Paste them into your bug report."));

    let lower = text.to_lowercase();
    for secret in [
        "orchard-secret",
        "hidden-branch-name",
        "other-secret-branch",
        "example.com",
        "mira",
        "okafor",
        &text_of(&checkout).to_lowercase(),
        &text_of(&linked).to_lowercase(),
        &text_of(&sandbox.root).to_lowercase(),
    ] {
        assert!(!lower.contains(secret), "{secret:?} is in the text:\n{text}");
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"))
        && home.len() > 3
    {
        assert!(!lower.contains(&home.to_lowercase()), "the home folder is in the text:\n{text}");
    }
    if let Ok(user) = std::env::var("USERNAME").or_else(|_| std::env::var("USER"))
        && user.len() >= 3
    {
        assert!(!lower.contains(&user.to_lowercase()), "the user name is in the text:\n{text}");
    }
}

/// Runs a task the app made and waits for its value.
fn pump_task<T: 'static>(cx: &mut TestAppContext, make: impl FnOnce(&mut App) -> Task<T>) -> T {
    let slot = Rc::new(RefCell::new(None));
    let task = cx.update(make);
    let sink = slot.clone();
    cx.update(|cx| {
        cx.spawn(async move |_| {
            *sink.borrow_mut() = Some(task.await);
        })
        .detach()
    });
    assert!(pump(cx, |_| slot.borrow().is_some()), "the task did not finish");
    slot.borrow_mut().take().unwrap()
}

// ---------------------------------------------------------------------------------------------- the clone dialog's authentication

#[gpui::test]
fn the_clone_dialog_has_authentication_fields_and_refuses_a_mode_that_does_not_fit_the_url(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("clone-auth");
    let parent = sandbox.path(&["clones"]);
    std::fs::create_dir_all(&parent).unwrap();
    let rig = Rig::new(cx, |_| {});
    rig.start(cx, None);
    assert!(rig.execute(cx, repository_commands::CLONE));
    let dialog = rig.dialog::<CloneDialog>(cx);
    let (url, destination) = dialog.read_with(cx, |d, _| (d.url, d.destination));
    // Git defaults: no authentication chosen.
    assert_eq!(dialog.read_with(cx, |d, cx| d.authentication(cx)), None);
    // The fields follow the dialog's own: after the URL and the destination, before "Speed up Git…".
    let labels: Vec<String> = dialog.read_with(cx, |d, _| {
        sgd_workspace::dialogs::FormModel::form(d).fields().map(|(_, field)| field.label().to_string()).collect()
    });
    assert_eq!(labels, ["Repository URL", "Destination folder", "Authentication", "Speed up Git for this repository"]);
    // HTTPS with an account name for a local path: refused before anything runs.
    let fields = dialog.read_with(cx, |d, _| d.authentication_fields().cloned()).expect("the settings give the fields");
    fields.update(cx, |fields, cx| fields.set_mode(sgd_workspace::settings::AuthenticationMode::HTTPS_GCM, cx));
    assert_eq!(
        dialog.read_with(cx, |d, cx| d.authentication(cx).map(|a| a.kind)),
        Some(sgd_core::GitAuthenticationKind::HttpsGcm)
    );
    set_text(cx, &dialog, url, &text_of(&sandbox.path(&["nowhere.git"])));
    set_text(cx, &dialog, destination, &text_of(&parent.join("never")));
    assert!(!dialog.read_with(cx, |d, cx| d.can_accept(cx)));
    let problem = fields.read_with(cx, |fields, _| fields.shown_problem());
    assert_eq!(problem.as_deref(), Some("Choose an HTTPS URL to sign in with an account name."));
    // Automatic goes with every address.
    fields.update(cx, |fields, cx| fields.set_mode(sgd_workspace::settings::AuthenticationMode::GIT_DEFAULTS, cx));
    assert!(dialog.read_with(cx, |d, cx| d.can_accept(cx)));
    rig.cancel(cx, &dialog);
}

// ---------------------------------------------------------------------------------------------- removal

#[gpui::test]
fn removing_a_repository_forgets_its_identity_and_remote_authentication(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("forget");
    let (_, clone) = published(&sandbox, "forgotten");
    let rig = Rig::new(cx, |_| {});
    rig.start(cx, None);
    rig.open(cx, &clone);
    let common = rig.common_directory(cx);
    assert!(pump(cx, |cx| rig.settings.read_with(cx, |s, _| s.current().recent.len() == 1)));
    rig.update_settings(cx, |settings| {
        settings.remote_authentications.push(sgd_workspace::settings::SavedRemoteAuthentication {
            common_directory: common.clone(),
            remote: "origin".into(),
            authentication: GitAuthentication {
                kind: GitAuthenticationKind::HttpsGcm,
                client_path: None,
                key_path: None,
            },
        });
        sgd_workspace::settings::CommitIdentities::set_choice(
            settings,
            &common,
            sgd_workspace::settings::RepositoryIdentityChoice::profile(GitIdentity {
                name: "Mira Okafor".into(),
                email: "mira@example.com".into(),
            }),
        );
    });
    assert!(cx.update(|cx| rig.feature.authentication_for_remote(&common, "origin", cx)).is_some());
    assert_eq!(cx.update(|cx| rig.feature.authentication_for(&common, cx)).len(), 1);
    assert!(rig.execute(cx, repository_commands::REMOVE_REPOSITORY));
    let confirm = rig.current_dialog(cx).expect("asks first");
    cx.update(|cx| confirm.accept(cx));
    assert!(pump(cx, |cx| rig.settings.read_with(cx, |s, _| s.current().recent.is_empty())));
    let after = rig.current_settings(cx);
    assert!(after.remote_authentications.is_empty());
    assert!(after.author_by_repository.is_empty(), "{:?}", after.author_by_repository);
}

/// The question says so, and the message must not be back when the repository is opened again.
#[gpui::test]
fn removing_a_repository_forgets_its_unsent_message_and_no_other(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("unsent");
    let (removed, kept) = (repository(&sandbox, "removed"), repository(&sandbox, "kept"));
    let rig = Rig::new(cx, |_| {});
    rig.start(cx, None);
    let composer = rig.shell.read_with(cx, |shell, _| shell.composer().clone());
    let message = |cx: &mut TestAppContext| composer.read_with(cx, |composer, _| composer.message().to_string());
    for (repository, text) in [(&kept, "Stays"), (&removed, "Not sent")] {
        rig.open(cx, repository);
        composer.update(cx, |composer, cx| composer.set_message(text, cx));
    }
    rig.open(cx, &kept);
    assert_eq!(message(cx), "Stays");
    rig.open(cx, &removed);
    assert_eq!(message(cx), "Not sent");

    assert!(rig.execute(cx, repository_commands::REMOVE_REPOSITORY));
    let confirm = rig.current_dialog(cx).expect("asks first");
    cx.update(|cx| confirm.accept(cx));
    assert!(pump(cx, |cx| rig.settings.read_with(cx, |s, _| s.current().recent.len() == 1)));

    rig.open(cx, &removed);
    assert_eq!(message(cx), "", "the unsent message is back");
    rig.open(cx, &kept);
    assert_eq!(message(cx), "Stays");
}

// ---------------------------------------------------------------------------------------------- the one-time offer

#[gpui::test]
fn the_offer_asks_once_after_the_startup_open_and_counts_folders_that_exist(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("offer");
    let first = repository(&sandbox, "first");
    let second = repository(&sandbox, "second");
    let gone = sandbox.path(&["gone"]);
    let rig = Rig::command(cx, |settings| {
        settings.speed_up_git_offered = false;
        settings.recent.extend([recent(&first), recent(&second), recent(&gone)]);
    });
    rig.start(cx, Some(&first));
    assert!(pump(cx, |cx| rig.notice(cx).is_some()), "no question was asked");
    assert_eq!(rig.notice(cx).as_deref(), Some("Speed up Git for 2 repositories in your list?"));
    let buttons = rig.notice_buttons(cx);
    assert_eq!(buttons.iter().map(|(label, _)| label.as_str()).collect::<Vec<_>>(), ["Speed up", "Not now"]);
    assert_eq!(buttons[1].1.as_deref(), Some("Keep Git as it is. Repository settings can turn it on later."));
    assert!(rig.current_settings(cx).speed_up_git_offered);

    rig.press(cx, "Not now");
    assert_eq!(rig.notice(cx), None);
    assert!(rig.notice_buttons(cx).is_empty());
    assert!(!rig.operations.read_with(cx, |o, _| o.is_busy()));
    assert!(rig.recorder.applied().is_empty());

    // Asked once: the saved settings remember it.
    rig.settings.read_with(cx, |store, _| store.flush());
    let mut reloaded = SettingsStore::new(SettingsLocation::new(rig._folder.path(&["settings.json"])));
    reloaded.load();
    assert!(reloaded.current().speed_up_git_offered);
}

#[gpui::test]
fn the_offer_is_not_made_under_the_built_in_engine_and_keeps_its_one_time_flag(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("offer-built-in");
    let first = repository(&sandbox, "first");
    let second = repository(&sandbox, "second");
    let git = Git::native(Vec::new());
    let rig = Rig::with_git(cx, git.clone(), |settings| {
        settings.speed_up_git_offered = false;
        settings.recent.extend([recent(&first), recent(&second)]);
    });
    rig.start(cx, Some(&first));
    drain(cx, 5000);
    assert_eq!(rig.notice(cx), None, "the built-in engine cannot speed Git up, so nothing is offered");
    assert!(!rig.current_settings(cx).speed_up_git_offered, "the one-time flag was used up by an offer never made");
    assert!(rig.notice_buttons(cx).is_empty());
}

#[gpui::test]
fn an_empty_list_is_never_asked_about(cx: &mut TestAppContext) {
    let rig = Rig::command(cx, |settings| settings.speed_up_git_offered = false);
    rig.start(cx, None);
    assert!(pump(cx, |cx| rig.settings.read_with(cx, |s, _| s.current().speed_up_git_offered)));
    assert_eq!(rig.notice(cx), None);

    // A repository opened during that first start is not counted either.
    let sandbox = Sandbox::new("offer-opened");
    let repo = repository(&sandbox, "opened");
    let started = Rig::command(cx, |settings| settings.speed_up_git_offered = false);
    started.start(cx, Some(&repo));
    drain(cx, 300);
    assert!(started.current_settings(cx).speed_up_git_offered);
    assert_eq!(started.notice(cx), None);
}

#[gpui::test]
fn speed_up_goes_through_the_list_one_at_a_time_and_skips_missing_folders_and_bare_repositories(
    cx: &mut TestAppContext,
) {
    let sandbox = Sandbox::new("offer-all");
    let first = repository(&sandbox, "first");
    let second = repository(&sandbox, "second");
    let gone = sandbox.path(&["gone"]);
    let bare = sandbox.path(&["bare.git"]);
    run(&sandbox.root, &["init", "--bare", "--quiet", &text_of(&bare)]);
    let rig = Rig::command(cx, |settings| {
        settings.speed_up_git_offered = false;
        settings.recent.extend([
            recent(&first),
            recent(&gone),
            RecentRepository::new(text_of(&bare), text_of(&bare), text_of(&bare), None),
            recent(&second),
        ]);
    });
    rig.start(cx, Some(&first));
    assert!(pump(cx, |cx| rig.notice_buttons(cx).len() == 2));
    assert_eq!(rig.notice(cx).as_deref(), Some("Speed up Git for 3 repositories in your list?"));

    rig.press(cx, "Speed up");
    assert!(pump(cx, |cx| !rig.operations.read_with(cx, |o, _| o.is_busy())));
    let applied = rig.recorder.applied();
    assert_eq!(applied.len(), 2, "{applied:?}");
    assert!(PathKeys::same(Some(&applied[0]), Some(&text_of(&first))));
    assert!(PathKeys::same(Some(&applied[1]), Some(&text_of(&second))));
    // The missing folder was never counted; the bare repository has no working files.
    assert_eq!(
        rig.notice(cx).as_deref(),
        Some("Git speed-ups turned on for 2 repositories · 1 bare repository skipped")
    );
}

#[gpui::test]
fn a_failed_repository_is_reported_with_details_and_the_others_still_run(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("offer-failed");
    let first = repository(&sandbox, "first");
    let second = repository(&sandbox, "second");
    let rig = Rig::command(cx, |settings| {
        settings.speed_up_git_offered = false;
        settings.recent.extend([recent(&first), recent(&second)]);
    });
    *rig.recorder.fail_in.lock().unwrap() = Some(text_of(&first));
    rig.start(cx, Some(&first));
    assert!(pump(cx, |cx| rig.notice_buttons(cx).len() == 2));
    rig.press(cx, "Speed up");
    assert!(pump(cx, |cx| { rig.operations.read_with(cx, |o, _| !o.is_busy() && o.has_error()) }));
    let (summary, details, operation) = rig.operations.read_with(cx, |o, _| {
        let error = o.error().unwrap();
        (error.summary.clone(), error.details.clone(), error.operation.clone())
    });
    assert_eq!(summary, "Git speed-ups could not be turned on for 1 of 2 repositories");
    assert_eq!(details, "first: error: could not lock config file .git/config: File exists");
    assert_eq!(operation.as_deref(), Some("Speed up Git"));
    let applied = rig.recorder.applied();
    assert_eq!(applied.len(), 1);
    assert!(PathKeys::same(Some(&applied[0]), Some(&text_of(&second))));
}

#[gpui::test]
fn a_write_waiting_behind_a_speed_up_names_it_after_300_ms_and_gets_its_text_back(cx: &mut TestAppContext) {
    // The speed-up itself finishes at once here (a test's background work cannot wait for its thread), so the watch
    // is driven alone: it is what `SpeedUpFeature` starts around every apply.
    let sandbox = Sandbox::new("waiting");
    let repo = repository(&sandbox, "orchard");
    let rig = Rig::new(cx, |_| {});
    rig.start(cx, None);
    rig.open(cx, &repo);
    let (git, location) = rig.controller.read_with(cx, |c, _| {
        let session = c.session().unwrap();
        (session.git.clone(), session.location.clone())
    });
    let commit = rig
        .operations
        .update(cx, |tracker, cx| tracker.start("Committing…", OperationOptions::UNCANCELLABLE_WRITE, cx))
        .unwrap();
    let text =
        |cx: &mut TestAppContext| rig.operations.read_with(cx, |o, _| o.get(commit.id()).unwrap().text().to_string());
    rig.recorder.waiting.store(1, Ordering::SeqCst);
    let calls: Arc<dyn SpeedUpGit> = rig.recorder.clone();
    let watch = cx.update(|cx| WaitingWatch::start(&rig.operations, &calls, &git, &location, "orchard", cx));
    drain(cx, 150);
    assert_eq!(text(cx), "Committing…", "not named before 300 ms");

    drain(cx, 400);
    assert_eq!(text(cx), "Waiting for Git speed-ups on orchard…");
    assert_eq!(rig.operations.read_with(cx, |o, _| o.current().map(|operation| operation.id())), Some(commit.id()));
    rig.recorder.waiting.store(0, Ordering::SeqCst);
    cx.update(|cx| watch.end(cx));
    assert_eq!(text(cx), "Committing…");
    rig.operations.update(cx, |tracker, cx| tracker.complete(commit.id(), None, Vec::new(), cx));
}

// C#: UpdateCheckTests.The_shell_never_checks_by_itself.
#[gpui::test]
fn the_shell_never_checks_by_itself(cx: &mut TestAppContext) {
    use sgd_workspace::settings::UpdateCheckOutcome;

    // Tests, self-checks and renders build the shell without the desktop app's start: no client, no request.
    let rig = Rig::new(cx, |_| {});
    rig.start(cx, None);
    let updates = rig.shell.read_with(cx, |shell, _| shell.updates().cloned()).expect("the update check is attached");
    assert!(!updates.read_with(cx, |check, _| check.is_enabled()));
    let task = updates.update(cx, |check, cx| check.check_if_due(cx));
    assert_eq!(common::Slot::of(task, cx).wait(cx), UpdateCheckOutcome::NotEnabled);
    assert_eq!(updates.read_with(cx, |check, _| check.scheduled_runs()), 0);
    let settings = rig.current_settings(cx);
    assert!(settings.check_for_updates);
    assert_eq!(settings.last_update_check, None);
}

// ---------------------------------------------------------------------------------------------- the status row's commands

// C#: the `Platform.Shell` handlers of `ShellViewModel.AttachHandlers` (the status row's folder and terminal, the
// app icon) and the Details command.
#[gpui::test]
fn the_folder_terminal_and_project_page_commands_launch_through_the_platform(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("status-commands");
    let checkout = repository(&sandbox, "orchard");
    let rig = Rig::new(cx, |_| {});
    // Nothing is open: the folder and terminal commands need a checkout, the others do not.
    rig.start(cx, None);
    assert!(!rig.can_execute(cx, workspace_commands::OPEN_FOLDER));
    assert!(!rig.can_execute(cx, workspace_commands::OPEN_TERMINAL));
    assert!(rig.execute(cx, workspace_commands::OPEN_PROJECT_PAGE));
    assert!(pump(cx, |_| rig.launcher.calls().len() == 1), "{:?}", rig.launcher.calls());
    assert_eq!(rig.launcher.calls(), ["uri https://github.com/vladimirmoushkov/simple-git-desktop".to_string()]);

    rig.open(cx, &checkout);
    let path = rig.controller.read_with(cx, |c, _| c.session().unwrap().checkout_path());
    assert!(rig.execute(cx, workspace_commands::OPEN_FOLDER));
    assert!(rig.execute(cx, workspace_commands::OPEN_TERMINAL));
    assert!(pump(cx, |_| rig.launcher.calls().len() == 3), "{:?}", rig.launcher.calls());
    assert_eq!(rig.launcher.calls()[1..], [format!("folder {path}"), format!("terminal {path}")]);
    assert!(!rig.operations.read_with(cx, |o, _| o.has_error()));
}

#[gpui::test]
fn there_is_no_get_git_or_check_again_command_and_nothing_looks_for_git(cx: &mut TestAppContext) {
    let git = Git::native(Vec::new());
    let rig = Rig::with_git(cx, git.clone(), |_| {});
    rig.start(cx, None);
    rig.commands.read_with(cx, |registry, _| {
        assert!(registry.get("workspace.getGit").is_none());
        assert!(registry.get("workspace.checkGit").is_none());
    });
    assert!(rig.controller.read_with(cx, |c, _| !c.has_session() && !c.is_opening()));
    assert_eq!(git.cli_attempts(), Vec::<String>::new());
}

#[gpui::test]
fn details_opens_the_full_error_and_needs_one(cx: &mut TestAppContext) {
    let rig = Rig::new(cx, |_| {});
    rig.start(cx, None);
    assert!(!rig.can_execute(cx, workspace_commands::SHOW_ERROR_DETAILS));
    let error = OperationError::from_text("fatal: not a git repository\nhint: run git init", Some("Fetching origin…"));
    rig.operations.update(cx, |tracker, cx| tracker.report_error(error, cx));
    cx.run_until_parked();
    assert!(rig.can_execute(cx, workspace_commands::SHOW_ERROR_DETAILS));
    assert!(rig.execute(cx, workspace_commands::SHOW_ERROR_DETAILS));
    let dialog = rig.dialog::<MessageDialog>(cx);
    assert_eq!(dialog.read_with(cx, |dialog, _| dialog.dialog().title.to_string()), "Fetching origin");
    assert!(dialog.read_with(cx, |dialog, _| dialog.has_details()));
    // The error stays in the status row until it is dismissed.
    assert!(rig.operations.read_with(cx, |o, _| o.has_error()));
}

#[gpui::test]
fn a_command_that_fails_is_reported_in_the_status_row_under_its_label(cx: &mut TestAppContext) {
    let rig = Rig::new(cx, |_| {});
    rig.start(cx, None);
    rig.commands.update(cx, |commands, cx| {
        commands.set_handler(
            workspace_commands::OPEN_PROJECT_PAGE,
            CommandHandler::fallible(|_, _| anyhow::bail!("The browser could not be started.")),
            cx,
        );
    });
    assert!(!rig.execute(cx, workspace_commands::OPEN_PROJECT_PAGE));
    cx.run_until_parked();
    let error = rig.operations.read_with(cx, |o, _| o.error().cloned()).expect("the failure is shown");
    assert_eq!(error.summary, "The browser could not be started.");
    assert_eq!(error.operation.as_deref(), Some("Simple Git Desktop on GitHub"));
}

#[gpui::test(iterations = 16)]
fn closing_repository_settings_ends_its_connection_check(cx: &mut TestAppContext) {
    // A server of ours that takes the connection and never answers (this computer only).
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/a.git", listener.local_addr().unwrap().port());
    let sandbox = Sandbox::new("check-closed");
    let repo = repository(&sandbox, "checked");
    run(&repo, &["remote", "add", "origin", &url]);
    let rig = Rig::new(cx, |_| {});
    rig.start(cx, None);
    rig.open(cx, &repo);
    assert!(rig.execute(cx, repository_commands::REPOSITORY_SETTINGS));
    let dialog = rig.dialog::<RepositorySettingsDialog>(cx);
    assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| dialog.can_check())));
    dialog.update(cx, |dialog, cx| dialog.check_connection(cx));
    let token = rig.operations.read_with(cx, |operations, _| {
        operations.running().iter().find(|op| op.text().starts_with("Checking")).map(|op| op.cancel_token().clone())
    });
    let token = token.expect("the check is an operation");
    // (the test's own way out of a check that has begun to wait on the test's thread: the server hangs up. It does not
    // cancel, so that only the app can have done that.)
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(1));
        listener.set_nonblocking(true).unwrap();
        while listener.accept().is_ok() {}
        drop(listener);
    });
    drop(dialog);
    let any = rig.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).expect("the dialog is open");
    cx.update(|cx| any.cancel(cx));
    drop(any);
    cx.update(|_| {});
    // (one task at a time, each followed by an update as in the window, so that the closed dialog is released)
    while cx.executor().tick() {
        cx.update(|_| {});
    }
    assert!(
        pump(cx, |cx| rig.operations.read_with(cx, |operations, _| operations.running().is_empty())),
        "the check never ends"
    );
    assert!(token.is_cancelled(), "closing did not cancel the check");
}
