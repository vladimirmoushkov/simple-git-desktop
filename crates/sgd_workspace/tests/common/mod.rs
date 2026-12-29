//! Test harness for sgd_workspace's integration tests. Port of `tests/SimpleGit.Workspace.Tests/TestGitConfig.cs`,
//! `TestGit` and `ChangesHarness` in `ChangesHarness.cs`, and `HistorySandbox` and `WorkspaceHarness` in
//! `HistoryTestSupport.cs`.
//!
//! Each file in `tests/` is its own test binary; use this module with `mod common;`. Start every test with
//! `Sandbox::new(..)`, `common::git()` or `common::command_git()`, which set up the private Git configuration first.
//!
//! The view models run in a `gpui::TestAppContext`: its background tasks run on the test thread when the test pumps
//! (`pump`), and its timers fire only when the test clock advances, which `pump` does too.
#![allow(dead_code)]

use std::cell::Cell;
/// Git's own answers, read by the same readers as the engine's twin tests use.
#[path = "../../../sgd_core/tests/common/oracle.rs"]
pub mod oracle;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use gpui::{AppContext as _, Entity, TestAppContext};
use sgd_core::Git;
use sgd_workspace::dialogs::{AnyDialog, DialogModel, DialogService};
use sgd_workspace::operations::OperationTracker;
use sgd_workspace::platform::{FileWatcher, OsInfo};
use sgd_workspace::settings::{AppSettings, SettingsLocation, SettingsStore};
use sgd_workspace::shell::{ComposerViewModel, ShellOptions, ShellViewModel};
use sgd_workspace::workflow::{
    ChangesActions, ChangesWorkflow, FileItem, HistoryWorkflow, StartupRead, StashActions, StashWorkflow,
    WorkspaceController, WorkspaceView,
};

struct Environment {
    root: PathBuf,
    git: PathBuf,
}

/// C#: `TestGitConfig` (a module initializer). The one private global Git configuration of this test process:
/// `GIT_CONFIG_GLOBAL` is process-wide and every Git process the code under test starts inherits it. Never the
/// user's configuration.
///
/// This is the only place a test may change the process environment (docs/RUST.md, "Tests"). It runs once, before
/// any test of the binary starts Git: every test enters through `git()`, `command_git()`, `Sandbox::new` or `Harness::open`, which
/// wait for it.
fn environment() -> &'static Environment {
    static ENVIRONMENT: OnceLock<Environment> = OnceLock::new();
    ENVIRONMENT.get_or_init(|| {
        let temp = long_form(std::env::temp_dir());
        remove_stale_roots(&temp);
        let root = temp.join(format!("simplegit-workspace-tests-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("create the test root");
        let config = root.join("gitconfig");
        std::fs::write(
            &config,
            "[user]\n\tname = Test Author\n\temail = test@example.invalid\n[init]\n\tdefaultBranch = main\n\
             [advice]\n\tdetachedHead = false\n[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n\
             [protocol \"file\"]\n\tallow = always\n[protocol \"ext\"]\n\tallow = always\n[credential]\n\thelper =\n\
             [core]\n\tautocrlf = false\n",
        )
        .expect("write the test Git configuration");
        // GIT_CONFIG_GLOBAL replaces only the global file: `HOME` and `XDG_CONFIG_HOME` still name the real profile,
        // where `~/.config/git/config` (refused by the built-in engine) and the XDG ignore and attributes files would
        // reach the tests. A private, empty XDG folder stands in for both (Core.Tests do the same).
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".config").join("git")).expect("create the test home");
        // SAFETY: runs once, before any test of this binary reads the environment or starts Git (see above).
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
            std::env::set_var("GIT_CONFIG_GLOBAL", &config);
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
            std::env::set_var("GIT_TERMINAL_PROMPT", "0");
            std::env::set_var("GCM_INTERACTIVE", "never");
            no_ssh::guard(&root);
        }
        let git = test_git::test_git().expect(test_git::MISSING);
        Environment { root, git }
    })
}

/// The long form of a folder: `%TEMP%` can be an 8.3 short path (`RUNNER~1`) while Git reports long ones, and the
/// registry compares paths as text (C#: `GitSandbox` takes `LocalApplicationData\Temp`).
fn long_form(path: PathBuf) -> PathBuf {
    match std::fs::canonicalize(&path) {
        Ok(full) => match full.to_string_lossy().strip_prefix(r"\\?\") {
            Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
            Some(_) => path,
            // Elsewhere: links resolved (macOS: `/var` is a link to `/private/var`, and Git reports the latter).
            None => full,
        },
        Err(_) => path,
    }
}

/// Test runs that ended without cleaning up leave their root; remove the ones older than a day, so concurrent runs
/// are never touched.
fn remove_stale_roots(temp: &Path) {
    let Ok(entries) = std::fs::read_dir(temp) else { return };
    for entry in entries.flatten() {
        // Only this binary's roots (`simplegit-workspace-tests-<process id>` folders), not the C# tests' config files.
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours = name
            .strip_prefix("simplegit-workspace-tests-")
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
        if !ours || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if old.is_some_and(|age| age.as_secs() > 24 * 3600) {
            try_delete(&entry.path());
        }
    }
}

/// The Git executable the tests use (`SIMPLE_GIT_DESKTOP_TEST_GIT`, or the first in `PATH`).
pub fn git_executable() -> PathBuf {
    environment().git.clone()
}

/// The app's engine: the built-in one (`Git::native`), which never starts a Git program. A test sets up and checks on
/// disk with `run` and its relatives, which start the Git command line as the test's own tool.
pub fn git() -> Git {
    environment();
    Git::native(Vec::<(String, String)>::new())
}

/// A Git that runs the Git program (`sgd_core`'s `command-git` feature), which no shipped build does: only for the
/// tests that are about that route, such as the comparisons of the two.
pub fn command_git() -> Git {
    let git = Git::with_executable(environment().git.clone());
    // Where this Git reads its configuration is known before the first read, so the in-process routes are allowed at
    // once on every system (C#: `ConfirmLocationsAsync`).
    git.locations().confirmed();
    git
}

/// A temporary folder for one test, deleted when dropped (C#: `TestGit.NewRoot`, `HistorySandbox`). Commits get
/// dates five minutes apart, so History's order never depends on the machine's speed.
pub struct Sandbox {
    pub root: PathBuf,
    clock: Cell<i64>,
}

impl Sandbox {
    /// `name` is the test's name; a counter keeps folders apart.
    pub fn new(name: &str) -> Sandbox {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let root = environment().root.join(format!("{name}-{}", COUNTER.fetch_add(1, Ordering::Relaxed) + 1));
        std::fs::create_dir_all(&root).expect("create the sandbox");
        // 2026-01-05 09:00:00 UTC, as `HistorySandbox`.
        Sandbox { root, clock: Cell::new(1_767_603_600) }
    }

    pub fn path(&self, parts: &[&str]) -> PathBuf {
        parts.iter().fold(self.root.clone(), |path, part| path.join(part))
    }

    /// A repository with deterministic settings; returns its checkout path.
    pub fn init(&self, name: &str) -> PathBuf {
        let path = self.path(&[name]);
        std::fs::create_dir_all(&path).expect("create the repository folder");
        run(&path, &["init", "--quiet", "--initial-branch=main"]);
        run(&path, &["config", "core.autocrlf", "false"]);
        run(&path, &["config", "commit.gpgsign", "false"]);
        path
    }

    /// C#: `TestGit.NewRepository`: a repository with one commit of `files` (none: no commit).
    pub fn repository(&self, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let path = self.init(name);
        for (file, text) in files {
            self.write(&path, file, text);
        }
        if !files.is_empty() {
            self.commit(&path, "Initial import");
        }
        path
    }

    pub fn write(&self, directory: &Path, relative: &str, content: &str) -> PathBuf {
        self.write_bytes(directory, relative, content.as_bytes())
    }

    pub fn write_bytes(&self, directory: &Path, relative: &str, content: &[u8]) -> PathBuf {
        let full = directory.join(relative);
        std::fs::create_dir_all(full.parent().expect("a file has a folder")).expect("create the folder");
        std::fs::write(&full, content).expect("write the file");
        full
    }

    /// `git add -A` and a commit (empty allowed) five minutes after the previous one; returns its id.
    pub fn commit(&self, directory: &Path, message: &str) -> String {
        run(directory, &["add", "-A"]);
        self.commit_staged(directory, message)
    }

    /// A commit of what is staged (C#: `Commit(message, all: false)`).
    pub fn commit_staged(&self, directory: &Path, message: &str) -> String {
        self.clock.set(self.clock.get() + 300);
        let date = format!("{} +0000", self.clock.get());
        run_with(
            &[("GIT_AUTHOR_DATE", &date), ("GIT_COMMITTER_DATE", &date)],
            directory,
            &["commit", "--quiet", "--allow-empty", "-m", message],
        );
        head(directory)
    }

    /// Imports `count` linear commits (one file changing) through fast-import, quickly (C#: `HistorySandbox.Import`).
    pub fn import(&self, directory: &Path, count: usize, subject: &str) -> String {
        let mut stream = String::new();
        for index in 1..=count {
            let message = format!("{subject} {index}\n");
            let content = format!("line {index}\n");
            stream.push_str("commit refs/heads/main\n");
            stream.push_str(&format!(
                "committer Test Author <test@example.invalid> {} +0000\n",
                1_700_000_000 + index * 60
            ));
            stream.push_str(&format!("data {}\n{message}", message.len()));
            stream.push_str(&format!("M 100644 inline counter.txt\ndata {}\n{content}\n", content.len()));
        }
        run_input(directory, &stream, &["fast-import", "--quiet"]);
        run(directory, &["reset", "--quiet", "--hard", "main"]);
        head(directory)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        try_delete(&self.root);
        no_ssh::check();
    }
}

pub fn head(directory: &Path) -> String {
    run(directory, &["rev-parse", "HEAD"]).trim().to_string()
}

/// The test's Git, for what `run` cannot do (a server that goes on).
pub fn command() -> Command {
    Command::new(&environment().git)
}

/// Runs the test's Git in `directory` and returns its output; panics with Git's error when it fails.
pub fn run(directory: &Path, args: &[&str]) -> String {
    run_process(directory, None, &[], args)
}

/// As `run`, with variables for this one Git process. Never set them on the test process: tests run in parallel.
pub fn run_with(environment: &[(&str, &str)], directory: &Path, args: &[&str]) -> String {
    run_process(directory, None, environment, args)
}

pub fn run_input(directory: &Path, input: &str, args: &[&str]) -> String {
    run_process(directory, Some(input), &[], args)
}

pub fn run_process(directory: &Path, input: Option<&str>, variables: &[(&str, &str)], args: &[&str]) -> String {
    use std::io::Write;
    let mut command = command();
    command.current_dir(directory).args(["-c", "core.quotepath=false"]).args(args).env("LC_ALL", "C");
    for (name, value) in variables {
        command.env(name, value);
    }
    command
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn().expect("start git");
    if let Some(input) = input {
        let mut stdin = child.stdin.take().expect("stdin");
        stdin.write_all(input.as_bytes()).expect("write to git");
    }
    let output = child.wait_with_output().expect("wait for git");
    if !output.status.success() {
        panic!(
            "git {} failed ({:?}): {}",
            args.join(" "),
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    String::from_utf8(output.stdout).expect("git's output is UTF-8")
}

#[path = "../../../sgd_core/tests/common/no_ssh.rs"]
pub mod no_ssh;
#[path = "../../../sgd_core/tests/common/test_git.rs"]
pub mod test_git;

/// Whether this program runs where names that differ only in capitals are one, as on the disks of Windows and macOS.
/// On Linux `row` is run once more in such a folder (`sgd_core`'s `one_name.c`), and false is answered here.
pub fn on_a_disk_that_ignores_capitals(row: &str) -> bool {
    if !cfg!(target_os = "linux") || std::env::var_os("SGD_ONE_NAME").is_some() {
        return true;
    }
    let sandbox = Sandbox::new("one-name");
    let library = sandbox.path(&["one_name.so"]);
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sgd_core/tests/common/one_name.c");
    let mut compiler = Command::new("cc");
    compiler.args(["-shared", "-fPIC", "-w", "-o"]).arg(&library).arg(source).arg("-ldl");
    let built = compiler.output().expect("a C compiler builds the disk that ignores capitals");
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let place = sandbox.path(&["disk"]);
    std::fs::create_dir_all(&place).unwrap();
    let mut program = Command::new(std::env::current_exe().expect("this program"));
    program.env("LD_PRELOAD", &library).env("SGD_ONE_NAME", &place).env("TMPDIR", &place);
    let output = program.args(["--exact", row, "--nocapture"]).output().expect("start this program again");
    let said = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
    assert!(output.status.success() && said.contains("test result: ok. 1 passed"), "{said}");
    false
}

#[path = "pump.rs"]
mod pump_support;
pub use pump_support::{drain, pump, try_delete};

/// The real shell over a real checkout (C#: `ChangesHarness` and `WorkspaceHarness`).
pub struct Harness {
    pub shell: Entity<ShellViewModel>,
    pub controller: Entity<WorkspaceController>,
    pub changes: Entity<ChangesWorkflow>,
    pub history: Entity<HistoryWorkflow>,
    pub operations: Entity<OperationTracker>,
    pub composer: Entity<ComposerViewModel>,
    pub actions: Entity<ChangesActions>,
    pub stash_actions: Entity<StashActions>,
    pub stashes: Entity<StashWorkflow>,
    pub dialogs: Entity<DialogService>,
    pub settings: Entity<SettingsStore>,
    pub settings_folder: Rc<Sandbox>,
    /// The app's waits end when this is advanced.
    #[allow(dead_code)]
    pub clock: Arc<sgd_workspace::threading::ManualClock>,
}

impl Harness {
    pub fn open(cx: &mut TestAppContext, checkout: &Path) -> Harness {
        Self::open_with(cx, checkout, None)
    }

    /// Opens `checkout` and waits until it is open and the reads after it have settled.
    pub fn open_with(cx: &mut TestAppContext, checkout: &Path, watcher: Option<Arc<dyn FileWatcher>>) -> Harness {
        Self::open_in(cx, git(), checkout, watcher, Rc::new(Sandbox::new("settings")), |_| {})
    }

    /// As `open`, with `configure` applied to the loaded settings first (C#: `ChangesHarness.OpenAsync`'s `configure`).
    pub fn open_configured(
        cx: &mut TestAppContext,
        checkout: &Path,
        configure: impl FnOnce(&mut AppSettings),
    ) -> Harness {
        Self::open_in(cx, git(), checkout, None, Rc::new(Sandbox::new("settings")), configure)
    }

    /// `open`, with the engine handed back: `git.cli_attempts()` lists what it could not do and refused.
    pub fn open_native(cx: &mut TestAppContext, checkout: &Path) -> (Harness, Git) {
        Self::open_native_configured(cx, checkout, |_| {})
    }

    /// `open_native`, with `configure` applied to the loaded settings first.
    pub fn open_native_configured(
        cx: &mut TestAppContext,
        checkout: &Path,
        configure: impl FnOnce(&mut AppSettings),
    ) -> (Harness, Git) {
        let git = git();
        let folder = Rc::new(Sandbox::new("settings"));
        (Self::open_in(cx, git.clone(), checkout, None, folder, configure), git)
    }

    /// `open_native` with the file watcher given.
    pub fn open_native_with(cx: &mut TestAppContext, checkout: &Path, watcher: Arc<dyn FileWatcher>) -> (Harness, Git) {
        let git = git();
        let folder = Rc::new(Sandbox::new("settings"));
        (Self::open_in(cx, git.clone(), checkout, Some(watcher), folder, |_| {}), git)
    }

    /// A new shell over the settings folder of an earlier one: a restart (drafts and choices are read from it).
    pub fn restart(&self, cx: &mut TestAppContext, checkout: &Path) -> Harness {
        self.composer.read_with(cx, |composer, _| composer.drafts().flush());
        self.settings.read_with(cx, |settings, _| settings.flush());
        Self::open_in(cx, git(), checkout, None, self.settings_folder.clone(), |_| {})
    }

    fn open_in(
        cx: &mut TestAppContext,
        git: Git,
        checkout: &Path,
        watcher: Option<Arc<dyn FileWatcher>>,
        settings_folder: Rc<Sandbox>,
        configure: impl FnOnce(&mut AppSettings),
    ) -> Harness {
        let harness = Self::start(cx, git, Some(checkout), watcher, settings_folder, configure);
        let opened = pump(cx, |cx| {
            harness.controller.read_with(cx, |c, _| !c.is_opening())
                || harness.operations.read_with(cx, |o, _| o.has_error())
        });
        assert!(opened, "the checkout did not open");
        let error =
            harness.operations.read_with(cx, |o, _| o.error().map(|e| format!("{}: {:?}", e.summary, e.details)));
        assert!(harness.controller.read_with(cx, |c, _| c.has_session()), "the checkout did not open: {error:?}");
        harness.when_idle(cx);
        harness
    }

    /// The shell over `git`, started on `checkout` (none: the Welcome view), without waiting for or asserting anything:
    /// for the tests that look at a checkout that does not open.
    pub fn start(
        cx: &mut TestAppContext,
        git: Git,
        checkout: Option<&Path>,
        watcher: Option<Arc<dyn FileWatcher>>,
        settings_folder: Rc<Sandbox>,
        configure: impl FnOnce(&mut AppSettings),
    ) -> Harness {
        Self::start_with(cx, git, checkout, None, watcher, settings_folder, configure)
    }

    /// `start` with the read that `main` began before the window (the app's own start without a path).
    pub fn start_with(
        cx: &mut TestAppContext,
        git: Git,
        checkout: Option<&Path>,
        startup: Option<StartupRead>,
        watcher: Option<Arc<dyn FileWatcher>>,
        settings_folder: Rc<Sandbox>,
        configure: impl FnOnce(&mut AppSettings),
    ) -> Harness {
        let mut settings = SettingsStore::new(SettingsLocation::new(settings_folder.path(&["settings.json"])));
        settings.load();
        settings.update(configure);
        let clock = sgd_workspace::threading::ManualClock::new();
        let app_clock = clock.clone();
        let shell = cx.new(|cx| {
            ShellViewModel::new(
                ShellOptions { git, watcher, settings, comparisons: None, os: OsInfo::current(), clock: app_clock },
                cx,
            )
        });
        shell.update(cx, |shell, cx| {
            if let Some(startup) = startup {
                shell.use_startup_read(Arc::new(startup), cx);
            }
            shell.start(checkout, cx)
        });
        let (controller, operations) =
            shell.read_with(cx, |shell, _| (shell.workspace().clone(), shell.operations().clone()));
        let (changes, history, stashes) = controller.read_with(cx, |controller, _| {
            (controller.changes().clone(), controller.history().clone(), controller.stashes().clone())
        });
        let (composer, actions, stash_actions, dialogs, settings) = shell.read_with(cx, |shell, _| {
            (
                shell.composer().clone(),
                shell.changes_actions().clone(),
                shell.stash_actions().clone(),
                shell.dialogs().clone(),
                shell.settings().clone(),
            )
        });
        Harness {
            shell,
            controller,
            changes,
            history,
            operations,
            composer,
            actions,
            stash_actions,
            stashes,
            dialogs,
            settings,
            settings_folder,
            clock,
        }
    }

    /// Nothing is open, and the window shows the welcome view.
    pub fn shows_welcome(&self, cx: &mut TestAppContext) -> bool {
        self.shell.read_with(cx, |shell, cx| shell.show_welcome(cx))
    }

    /// The folder name of the open checkout.
    pub fn open_name(&self, cx: &mut TestAppContext) -> Option<String> {
        self.controller.read_with(cx, |c, _| c.session().map(|session| session.worktree_name.clone()))
    }

    /// No operation runs and the reads started after it have settled (C#: `WhenIdleAsync`).
    pub fn when_idle(&self, cx: &mut TestAppContext) {
        drain(cx, 30);
        assert!(pump(cx, |cx| self.is_idle(cx)), "the shell did not become idle");
        drain(cx, 150);
        assert!(pump(cx, |cx| self.is_idle(cx)), "the shell did not become idle");
    }

    fn is_idle(&self, cx: &mut TestAppContext) -> bool {
        let operations = self.operations.read_with(cx, |o, _| o.current().is_none_or(|op| !op.is_running()));
        operations && !self.controller.read_with(cx, |c, _| c.is_opening())
    }

    /// F5 (C#: `RefreshAsync`).
    pub fn refresh(&self, cx: &mut TestAppContext) {
        self.controller.update(cx, |controller, cx| controller.refresh(false, cx));
        self.when_idle(cx);
    }

    /// C#: `WorkspaceHarness.EnterHistory`.
    pub fn enter_history(&self, cx: &mut TestAppContext) {
        self.controller.update(cx, |controller, cx| controller.set_view(WorkspaceView::History, cx));
        self.wait_commits(cx);
    }

    /// C#: `WorkspaceHarness.WaitCommits`.
    pub fn wait_commits(&self, cx: &mut TestAppContext) {
        let loaded = pump(cx, |cx| {
            self.history.read_with(cx, |h, _| !h.is_loading_commits() && h.page().is_some() && !h.is_loading_files())
        });
        assert!(loaded, "History did not load");
    }

    /// C#: `WorkspaceHarness.Refresh`: F5, then the History page.
    pub fn refresh_history(&self, cx: &mut TestAppContext) {
        let generation = self.controller.read_with(cx, |c, _| c.generation());
        self.controller.update(cx, |controller, cx| controller.refresh(false, cx));
        assert!(pump(cx, |cx| self.is_idle(cx) && self.controller.read_with(cx, |c, _| c.generation() > generation)));
        self.wait_commits(cx);
    }

    pub fn unstaged(&self, cx: &mut TestAppContext, path: &str) -> Arc<FileItem> {
        self.changes.read_with(cx, |changes, _| {
            changes.unstaged().iter().find(|item| item.path == path).cloned().expect("an unstaged file")
        })
    }

    pub fn unstaged_paths(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.changes.read_with(cx, |changes, _| changes.unstaged().iter().map(|item| item.path.clone()).collect())
    }
}

impl Harness {
    /// The message of the composer's box.
    pub fn message(&self, cx: &mut TestAppContext) -> String {
        self.composer.read_with(cx, |composer, _| composer.message().to_string())
    }

    /// The user types a message.
    pub fn type_message(&self, cx: &mut TestAppContext, text: &str) {
        self.composer.update(cx, |composer, cx| composer.set_message(text, cx));
    }

    /// The paths of the staged list.
    pub fn staged_paths(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.changes.read_with(cx, |changes, _| changes.staged().iter().map(|item| item.path.clone()).collect())
    }

    pub fn staged(&self, cx: &mut TestAppContext, path: &str) -> Arc<FileItem> {
        self.changes.read_with(cx, |changes, _| {
            changes.staged().iter().find(|item| item.path == path).cloned().expect("a staged file")
        })
    }

    pub fn notice(&self, cx: &mut TestAppContext) -> Option<String> {
        self.operations.read_with(cx, |operations, _| operations.notice().map(|notice| notice.to_string()))
    }

    /// The open dialog, if it is a `D`.
    pub fn dialog<D: DialogModel>(&self, cx: &mut TestAppContext) -> Option<Entity<D>> {
        self.dialogs.read_with(cx, |dialogs, _| dialogs.current().and_then(AnyDialog::downcast::<D>))
    }

    /// Accepts the open dialog.
    pub fn accept(&self, cx: &mut TestAppContext) {
        let current = self.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).expect("a dialog is open");
        cx.update(|cx| current.accept(cx));
    }

    /// Waits for a dialog of type `D` to open.
    pub fn wait_dialog<D: DialogModel>(&self, cx: &mut TestAppContext) -> Entity<D> {
        assert!(pump(cx, |cx| self.dialog::<D>(cx).is_some()), "the dialog did not open");
        self.dialog::<D>(cx).unwrap()
    }

    pub fn is_dialog_open(&self, cx: &mut TestAppContext) -> bool {
        self.dialogs.read_with(cx, |dialogs, _| dialogs.is_open())
    }
}

/// A slot a spawned task's result is written to; `wait` pumps until it is filled.
pub struct Slot<T>(Rc<Cell<Option<T>>>);

impl<T: 'static> Slot<T> {
    pub fn of(task: gpui::Task<T>, cx: &mut TestAppContext) -> Slot<T> {
        let slot = Rc::new(Cell::new(None));
        let writer = slot.clone();
        cx.update(|cx| cx.spawn(async move |_| writer.set(Some(task.await))).detach());
        Slot(slot)
    }

    pub fn is_done(&self) -> bool {
        let value = self.0.take();
        let done = value.is_some();
        self.0.set(value);
        done
    }

    pub fn wait(self, cx: &mut TestAppContext) -> T {
        assert!(pump(cx, |_| self.is_done()), "the task did not finish");
        self.0.take().expect("the task finished")
    }
}

/// `git status --porcelain -z` as (code, path) pairs, in Git's order (C#: `TestGit.Status`; a rename's old path is
/// left out).
pub fn status(directory: &Path) -> Vec<(String, String)> {
    let output = run(directory, &["status", "--porcelain=v1", "-z", "--untracked-files=all"]);
    let mut entries = Vec::new();
    let mut fields = output.split('\0').filter(|field| !field.is_empty());
    while let Some(field) = fields.next() {
        let (code, path) = field.split_at(2);
        if code.contains('R') || code.contains('C') {
            fields.next();
        }
        entries.push((code.to_string(), path[1..].to_string()));
    }
    entries
}
