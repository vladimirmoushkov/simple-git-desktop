//! Port of `LinuxLaunchTests` (tests/SimpleGit.Workspace.Tests/LinuxLaunchTests.cs).
//!
//! Linux only (they return at once elsewhere; CI's Linux job and the Linux containers run them): discovery and launch
//! plans against this machine's real probe, with fake `xdg-open`, `dbus-send`, terminals, `ssh` and
//! `git-credential-manager` scripts that record how they were started. The plans are run the way the desktop launcher
//! runs them (arguments one by one).
//!
//! Deviation, for safety: C# puts the fakes first on `PATH` and keeps `/usr/bin:/bin` behind them, so a real
//! `x-terminal-emulator` or `xdg-open` could be started when no fake stands in front of it. Here `PATH` is the fake
//! folder alone, so only the recording scripts can ever be found, never a real program of the machine the tests run on.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use super::{
    KnownFolder, LaunchMode, LaunchPlan, LaunchPlanner, MachineProbe, OsFamily, SshClientKind, SystemProbe,
    ToolDiscovery,
};
use std::sync::Arc;

/// This machine's real probe, but with its own PATH (the fakes only) and `$TERMINAL`: the planner and discovery read
/// the environment through the probe, so nothing is set on the test process while other tests run.
struct FakesFirst {
    machine: MachineProbe,
    path: String,
    terminal: Mutex<Option<String>>,
}

impl SystemProbe for FakesFirst {
    fn os(&self) -> OsFamily {
        self.machine.os()
    }
    fn file_exists(&self, path: &str) -> bool {
        self.machine.file_exists(path)
    }
    fn directory_exists(&self, path: &str) -> bool {
        self.machine.directory_exists(path)
    }
    fn directories(&self, path: &str, pattern: &str) -> Vec<String> {
        self.machine.directories(path, pattern)
    }
    fn environment(&self, name: &str) -> Option<String> {
        match name {
            "PATH" => Some(self.path.clone()),
            "TERMINAL" => self.terminal.lock().unwrap().clone(),
            _ => self.machine.environment(name),
        }
    }
    fn folder(&self, folder: KnownFolder) -> String {
        self.machine.folder(folder)
    }
    fn named_pipes(&self) -> Vec<String> {
        self.machine.named_pipes()
    }
    fn real_path(&self, path: &str) -> String {
        self.machine.real_path(path)
    }
}

struct Fixture {
    root: tempfile::TempDir,
    bin: PathBuf,
    log: PathBuf,
    probe: Arc<FakesFirst>,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let probe = Arc::new(FakesFirst {
            machine: MachineProbe,
            path: bin.to_string_lossy().into_owned(),
            terminal: Mutex::new(None),
        });
        Self { log: root.path().join("log"), bin, root, probe }
    }

    fn fake(&self, name: &str, exit: i32) {
        let path = self.bin.join(name);
        let script = format!(
            "#!/bin/sh\nprintf '%s|%s|%s\\n' \"$(basename \"$0\")\" \"$PWD\" \"$*\" >> '{}'\nexit {exit}\n",
            self.log.display()
        );
        std::fs::write(&path, script).unwrap();
        make_executable(&path);
    }

    fn log(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log).map(|text| text.lines().map(str::to_string).collect()).unwrap_or_default()
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) {}

/// Starts a script the test has just written. Linux refuses to execute a file while any process still has it open for
/// writing, and a test of another thread that forks at the wrong moment holds a copy of the write handle until its own
/// exec (`ETXTBSY`, "Text file busy"): that is not what these tests check, so the start is repeated.
fn start_when_not_busy(command: &mut Command) -> std::process::ExitStatus {
    let mut attempts = 0;
    loop {
        match command.status() {
            Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 50 => {
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            result => return result.unwrap(),
        }
    }
}

/// Runs a plan like the desktop launcher: the first step that starts (or, for checks, exits 0) wins.
fn execute(plan: &LaunchPlan) -> Option<String> {
    for step in &plan.steps {
        let mut command = Command::new(&step.file_name);
        command.args(&step.arguments);
        if let Some(directory) = &step.working_directory {
            command.current_dir(directory);
        }
        let status = start_when_not_busy(&mut command);
        if step.mode != LaunchMode::StartAndCheck || status.success() {
            return Some(step.file_name.clone());
        }
    }
    None
}

// C#: Launchers_run_xdg_open_dbus_and_terminals_from_path
#[test]
fn launchers_run_xdg_open_dbus_and_terminals_from_path() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let test = Fixture::new();
    test.fake("xdg-open", 0);
    test.fake("dbus-send", 1); // no file manager service: reveal falls back to opening the folder
    test.fake("konsole", 0);
    let folder = test.root.path().join("my repo");
    std::fs::create_dir(&folder).unwrap();
    let file = folder.join("a b.txt");
    std::fs::write(&file, "x").unwrap();
    let (folder, file) = (folder.to_string_lossy().into_owned(), file.to_string_lossy().into_owned());
    let planner = LaunchPlanner::new(test.probe.clone());

    execute(&planner.open_folder(&folder));
    execute(&planner.reveal_file(&file));
    execute(&planner.open_terminal(&folder));
    *test.probe.terminal.lock().unwrap() = Some("xdg-open".into());
    execute(&planner.open_terminal(&folder));
    execute(&planner.open_in_editor(None, &file));

    let log = test.log();
    let current = std::env::current_dir().unwrap().to_string_lossy().into_owned();
    assert_eq!(log[0], format!("xdg-open|{current}|{folder}"));
    assert!(log[1].starts_with("dbus-send|"));
    assert!(log[1].contains(&format!("array:string:file://{}/a%20b.txt", folder.replace(' ', "%20"))), "{}", log[1]);
    assert!(log[2].ends_with(&format!("|{folder}")), "{}", log[2]); // reveal fell back to xdg-open on the folder
    assert_eq!(log[3], format!("konsole|{folder}|--workdir {folder}"));
    assert_eq!(log[4], format!("xdg-open|{folder}|")); // $TERMINAL wins, working directory only
    assert!(log[5].ends_with(&format!("|{file}")), "{}", log[5]);
}

// C#: Discovery_finds_fake_git_ssh_and_gcm_on_path
#[test]
fn discovery_finds_fake_git_ssh_and_gcm_on_path() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let test = Fixture::new();
    test.fake("git", 0);
    test.fake("ssh", 0);
    test.fake("git-credential-manager", 0);
    let discovery = ToolDiscovery::new(test.probe.clone());
    let bin = |name: &str| test.bin.join(name).to_string_lossy().into_owned();
    assert_eq!(discovery.git_candidates()[0], bin("git"));
    assert!(discovery.ssh_clients(SshClientKind::OpenSsh, None).contains(&bin("ssh")));
    assert!(discovery.ssh_clients(SshClientKind::Plink, None).is_empty());
    assert_eq!(discovery.credential_manager(None).path, Some(bin("git-credential-manager")));
}
