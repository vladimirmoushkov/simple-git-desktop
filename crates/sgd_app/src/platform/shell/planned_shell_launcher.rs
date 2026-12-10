//! Port of `Desktop/Platform/Shell/PlannedShellLauncher.cs` and `ShellLauncher.cs`.
//!
//! Runs the launch plans built by `LaunchPlanner` (Explorer / Finder / the Linux file manager, terminals, editors,
//! links): each step is tried in order until one starts. Failures become `ShellLaunchError` with the plan's
//! user-facing message. Blocking: callers run it with `cx.background_spawn`, as the C# ran it in `Task.Run`.
//!
//! Deviation: the process starting is behind `StepRunner` (`PlannedShellLauncher::with_runner`), so the tests run
//! plans against a recording runner and never start a real program.

use std::sync::Arc;
use std::time::Duration;

use sgd_workspace::platform::{
    EditorLauncher, LaunchMode, LaunchPlan, LaunchPlanner, MachineProbe, OsInfo, ShellLaunchError, ShellLauncher,
    SystemProbe,
};

use super::process_launcher::{OsStepRunner, StepRunner, require_file, require_folder, require_item, require_web_uri};
use super::terminal_command::{TerminalAttempt, TerminalCommand, TerminalPlan};

/// How long a `StartAndCheck` step (a DBus call) may take to answer.
const CHECK_TIMEOUT: Duration = Duration::from_secs(2);

/// C#: `PlannedShellLauncher`.
pub struct PlannedShellLauncher {
    planner: LaunchPlanner,
    runner: Arc<dyn StepRunner>,
    probe: Arc<dyn SystemProbe>,
}

impl PlannedShellLauncher {
    /// The launcher for this machine (C#: `ShellLauncher.Create()`: `new PlannedShellLauncher(LaunchPlanner.Current)`).
    pub fn current() -> Self {
        Self { planner: LaunchPlanner::current(), runner: Arc::new(OsStepRunner), probe: Arc::new(MachineProbe) }
    }

    /// A launcher over a planner, a runner and the probe the terminal command is built with (tests).
    pub fn with_runner(planner: LaunchPlanner, runner: Arc<dyn StepRunner>, probe: Arc<dyn SystemProbe>) -> Self {
        Self { planner, runner, probe }
    }

    /// Tries the plan's steps in order; the first that starts (or, for a check, exits 0) wins.
    pub fn execute(&self, plan: &LaunchPlan) -> Result<(), ShellLaunchError> {
        let mut last: Option<std::io::Error> = None;
        for step in &plan.steps {
            let attempt = match step.mode {
                LaunchMode::ShellOpen => {
                    self.runner.shell_open(&step.file_name, None, step.working_directory.as_deref()).map(|()| true)
                }
                LaunchMode::StartAndCheck => self
                    .runner
                    .start_and_wait(&step.file_name, &step.arguments, CHECK_TIMEOUT)
                    .map(|code| code == Some(0)),
                LaunchMode::Start => self
                    .runner
                    .start(
                        &step.file_name,
                        &step.arguments,
                        step.working_directory.as_deref(),
                        step.raw_arguments.as_deref(),
                    )
                    .map(|()| true),
            };
            match attempt {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(error) => last = Some(error),
            }
        }
        Err(match last {
            Some(error) => ShellLaunchError::with_inner(plan.failure_message.clone(), error),
            None => ShellLaunchError::new(plan.failure_message.clone()),
        })
    }

    fn run_terminal(&self, plan: &TerminalPlan) -> Result<(), ShellLaunchError> {
        let mut last: Option<std::io::Error> = None;
        for attempt in &plan.attempts {
            let result = match attempt {
                TerminalAttempt::ShellOpen { target, parameters, working_directory } => {
                    // The only attempt on Windows: its failure is the answer (C#: the exception's message).
                    return self
                        .runner
                        .shell_open(target, Some(parameters), Some(working_directory))
                        .map_err(Into::into);
                }
                TerminalAttempt::Start(step) => self.runner.start(
                    &step.file_name,
                    &step.arguments,
                    step.working_directory.as_deref(),
                    step.raw_arguments.as_deref(),
                ),
            };
            match result {
                Ok(()) => return Ok(()),
                Err(error) => last = Some(error),
            }
        }
        // One attempt and it failed (macOS): the OS's reason is the message; none found: the plan's.
        match (last, plan.attempts.len()) {
            (Some(error), 1) => Err(error.into()),
            (Some(error), _) => Err(ShellLaunchError::with_inner(plan.failure_message.clone(), error)),
            (None, _) => Err(ShellLaunchError::new(plan.failure_message.clone())),
        }
    }
}

impl ShellLauncher for PlannedShellLauncher {
    fn open_folder(&self, path: &str) -> Result<(), ShellLaunchError> {
        self.execute(&self.planner.open_folder(&require_folder(path)?))
    }

    fn reveal_file(&self, path: &str) -> Result<(), ShellLaunchError> {
        self.execute(&self.planner.reveal_file(&require_item(path)?))
    }

    fn open_terminal(&self, directory: &str) -> Result<(), ShellLaunchError> {
        self.execute(&self.planner.open_terminal(&require_folder(directory)?))
    }

    fn open_file(&self, path: &str) -> Result<(), ShellLaunchError> {
        self.execute(&self.planner.open_file(&require_file(path)?))
    }

    fn open_uri(&self, uri: &str) -> Result<(), ShellLaunchError> {
        self.execute(&self.planner.open_uri(&require_web_uri(uri)?))
    }

    // History feature: "Show commit in terminal" (`TerminalCommand`; Windows verified, Linux and macOS not run).
    fn can_run_in_terminal(&self) -> bool {
        true
    }

    fn run_in_terminal(&self, directory: &str, program: &str, arguments: &[String]) -> Result<(), ShellLaunchError> {
        let folder = require_folder(directory)?;
        let plan = TerminalCommand::plan(OsInfo::current(), &*self.probe, &folder, program, arguments)?;
        self.run_terminal(&plan)
    }
}

impl EditorLauncher for PlannedShellLauncher {
    fn open_in_editor(&self, editor_path: Option<&str>, file: &str) -> Result<(), ShellLaunchError> {
        self.execute(&self.planner.open_in_editor(editor_path, &require_file(file)?))
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::Mutex;

    use sgd_workspace::platform::fake_probe::FakeProbe;
    use sgd_workspace::platform::{LaunchStep, OsFamily};

    use super::*;

    /// Records what it was asked to start and fails or succeeds as told: nothing is ever started.
    #[derive(Default)]
    struct Recording {
        calls: Mutex<Vec<String>>,
        /// Calls (by program) that fail to start.
        failing: Vec<String>,
        /// The exit code a `start_and_wait` of each program answers (`None`: still running).
        exit_codes: Vec<(String, Option<i32>)>,
    }

    impl Recording {
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }

        fn note(&self, call: String, program: &str) -> io::Result<()> {
            self.calls.lock().unwrap().push(call);
            if self.failing.iter().any(|failing| failing == program) {
                Err(io::Error::new(io::ErrorKind::NotFound, format!("{program} could not be found")))
            } else {
                Ok(())
            }
        }
    }

    impl StepRunner for Recording {
        fn start(
            &self,
            file_name: &str,
            arguments: &[String],
            working_directory: Option<&str>,
            raw_arguments: Option<&str>,
        ) -> io::Result<()> {
            let mut step = LaunchStep::owned(file_name, arguments.to_vec());
            step.raw_arguments = raw_arguments.map(str::to_string);
            self.note(format!("start {step} in {working_directory:?}"), file_name)
        }

        fn start_and_wait(&self, file_name: &str, arguments: &[String], timeout: Duration) -> io::Result<Option<i32>> {
            self.note(format!("check {} {} within {timeout:?}", file_name, arguments.join(" ")), file_name)?;
            Ok(self.exit_codes.iter().find(|(program, _)| program == file_name).and_then(|(_, code)| *code))
        }

        fn shell_open(
            &self,
            target: &str,
            parameters: Option<&str>,
            working_directory: Option<&str>,
        ) -> io::Result<()> {
            self.note(format!("shell {target} {parameters:?} in {working_directory:?}"), target)
        }
    }

    fn linux_planner() -> LaunchPlanner {
        let probe = FakeProbe::new(OsFamily::Linux)
            .with_files(["/usr/bin/xdg-open", "/usr/bin/dbus-send", "/usr/bin/konsole", "/usr/bin/xterm"])
            .with_env("PATH", "/usr/bin");
        LaunchPlanner::new(Arc::new(probe))
    }

    fn make_launcher(planner: LaunchPlanner, runner: Recording) -> (PlannedShellLauncher, Arc<Recording>) {
        let runner = Arc::new(runner);
        let probe: Arc<dyn SystemProbe> = Arc::new(FakeProbe::new(OsFamily::Linux));
        (PlannedShellLauncher::with_runner(planner, runner.clone(), probe), runner)
    }

    // C#: the DBus reveal falls back to opening the folder when no file manager answers (QA Linux D9).
    #[test]
    fn a_check_step_that_does_not_exit_zero_falls_through_to_the_next_step() {
        let plan = linux_planner().reveal_file("/home/alex/dev/a.cs");
        for code in [Some(1), None] {
            let (launcher, runner) = make_launcher(
                linux_planner(),
                Recording { exit_codes: vec![("/usr/bin/dbus-send".into(), code)], ..Default::default() },
            );
            launcher.execute(&plan).unwrap();
            let calls = runner.calls();
            assert_eq!(calls.len(), 2, "{calls:?}");
            assert!(calls[0].starts_with("check /usr/bin/dbus-send --session --print-reply"), "{}", calls[0]);
            assert!(calls[0].ends_with("within 2s"));
            assert_eq!(calls[1], "start /usr/bin/xdg-open /home/alex/dev in None");
        }

        let (launcher, runner) = make_launcher(
            linux_planner(),
            Recording { exit_codes: vec![("/usr/bin/dbus-send".into(), Some(0))], ..Default::default() },
        );
        launcher.execute(&plan).unwrap();
        assert_eq!(runner.calls().len(), 1);
    }

    #[test]
    fn a_step_that_cannot_start_is_skipped_and_when_none_starts_the_plans_message_is_the_error() {
        let plan = linux_planner().open_terminal("/home/alex/dev");
        let (launcher, runner) = make_launcher(
            linux_planner(),
            Recording { failing: vec!["/usr/bin/konsole".into()], ..Default::default() },
        );
        launcher.execute(&plan).unwrap();
        assert_eq!(runner.calls().len(), 2);
        assert!(runner.calls()[1].starts_with("start /usr/bin/xterm"));

        let (launcher, runner) = make_launcher(
            linux_planner(),
            Recording { failing: vec!["/usr/bin/konsole".into(), "/usr/bin/xterm".into()], ..Default::default() },
        );
        let error = launcher.execute(&plan).unwrap_err();
        assert_eq!(runner.calls().len(), 2);
        assert_eq!(error.message(), plan.failure_message);
        assert!(std::error::Error::source(&error).unwrap().to_string().contains("xterm"));

        // A plan without steps (no xdg-open on PATH) fails with its message and no cause.
        let bare = LaunchPlanner::new(Arc::new(FakeProbe::new(OsFamily::Linux)));
        let (launcher, runner) = make_launcher(bare.clone(), Recording::default());
        let error = launcher.execute(&bare.open_folder("/x")).unwrap_err();
        assert!(error.message().contains("xdg-utils") && std::error::Error::source(&error).is_none());
        assert!(runner.calls().is_empty());
    }

    #[test]
    fn windows_steps_run_by_their_mode_with_raw_arguments_and_the_shell() {
        let probe = FakeProbe::new(OsFamily::Windows)
            .with_files([r"C:\Windows\System32\cmd.exe"])
            .with_env("ComSpec", r"C:\Windows\System32\cmd.exe");
        let planner = LaunchPlanner::new(Arc::new(probe));
        let (launcher, runner) = make_launcher(planner.clone(), Recording::default());
        launcher.execute(&planner.reveal_file(r"C:\dev\a.cs")).unwrap();
        launcher.execute(&planner.open_terminal(r"C:\dev")).unwrap();
        assert_eq!(
            runner.calls(),
            [
                r#"start C:\Windows\explorer.exe /select,"C:\dev\a.cs" in None"#.to_string(),
                r#"shell C:\Windows\System32\cmd.exe None in Some("C:\\dev")"#.to_string(),
            ]
        );
    }

    #[test]
    fn what_the_user_names_is_checked_before_anything_is_planned_or_started() {
        let folder = tempfile::tempdir().unwrap();
        let missing = folder.path().join("missing").to_string_lossy().into_owned();
        let file = folder.path().join("a.txt");
        std::fs::write(&file, "").unwrap();
        let file = file.to_string_lossy().into_owned();
        let (launcher, runner) = make_launcher(linux_planner(), Recording::default());

        assert_eq!(
            launcher.open_folder(&missing).unwrap_err().message(),
            format!("The folder {missing} does not exist.")
        );
        assert!(launcher.open_terminal(&file).is_err());
        assert_eq!(launcher.open_file(&missing).unwrap_err().message(), format!("The file {missing} does not exist."));
        assert_eq!(launcher.reveal_file(&missing).unwrap_err().message(), format!("{missing} does not exist."));
        assert_eq!(
            launcher.open_in_editor(None, &missing).unwrap_err().message(),
            format!("The file {missing} does not exist.")
        );
        assert_eq!(
            launcher.open_uri("file:///etc/passwd").unwrap_err().message(),
            "Only http and https links can be opened."
        );
        assert_eq!(
            launcher.run_in_terminal(&missing, "git", &[]).unwrap_err().message(),
            format!("The folder {missing} does not exist.")
        );
        assert!(runner.calls().is_empty());

        // What exists goes through the planner: xdg-open with the full path.
        launcher.open_file(&file).unwrap();
        launcher.open_uri("https://example.com").unwrap();
        launcher.open_in_editor(None, &file).unwrap();
        assert_eq!(
            runner.calls(),
            [
                format!("start /usr/bin/xdg-open {file} in None"),
                "start /usr/bin/xdg-open https://example.com/ in None".to_string(),
                format!("start /usr/bin/xdg-open {file} in None"),
            ]
        );
    }

    #[test]
    fn a_terminal_command_tries_each_attempt_and_names_the_failure() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().to_string_lossy().into_owned();
        let plan = |attempts: Vec<TerminalAttempt>| TerminalPlan {
            attempts,
            failure_message: "No terminal was found.".into(),
        };
        let start =
            |program: &str| TerminalAttempt::Start(LaunchStep::new(program, &["-e", "git"]).in_directory(root.clone()));

        let (launcher, runner) =
            make_launcher(linux_planner(), Recording { failing: vec!["/a".into()], ..Default::default() });
        launcher.run_terminal(&plan(vec![start("/a"), start("/b")])).unwrap();
        assert_eq!(runner.calls().len(), 2);

        let (launcher, _) = launcher_failing(&["/a", "/b"]);
        let error = launcher.run_terminal(&plan(vec![start("/a"), start("/b")])).unwrap_err();
        assert_eq!(error.message(), "No terminal was found.");
        let error = launcher.run_terminal(&plan(vec![start("/a")])).unwrap_err();
        assert_eq!(error.message(), "/a could not be found");
        let error = launcher.run_terminal(&plan(vec![])).unwrap_err();
        assert_eq!(error.message(), "No terminal was found.");
    }

    fn launcher_failing(programs: &[&str]) -> (PlannedShellLauncher, Arc<Recording>) {
        make_launcher(
            linux_planner(),
            Recording { failing: programs.iter().map(|program| program.to_string()).collect(), ..Default::default() },
        )
    }
}
