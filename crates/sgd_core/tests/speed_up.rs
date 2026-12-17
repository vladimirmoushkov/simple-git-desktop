//! Git's speed-ups (file monitor and untracked cache) against real Git in disposable repositories: detection, apply and
//! remove in the repository and its initialized submodules, refusals, simulated unsupported platforms, and deleting or
//! moving a worktree whose file monitor daemon runs. Every daemon a test starts is stopped before it ends. Port of
//! `SpeedUpTests.cs`.

mod common;

use common::{Sandbox, run};
use sgd_core::{
    Cancel, Change, Git, GitError, GitSpeedUpResult, RepositoryLocation, SPEED_UP_WRITE, SUBMODULE_STATUS_ARGUMENTS,
    SpeedUpPlatform, status_arguments,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DAEMON_PLATFORM: bool = cfg!(windows) || cfg!(target_os = "macos");

fn init_with_commit(sandbox: &Sandbox, name: &str) -> PathBuf {
    let repo = sandbox.init(name);
    sandbox.write(&repo, "a.txt", &format!("{name}\n"));
    sandbox.commit(&repo, "Initial commit");
    repo
}

fn open(git: &Git, path: &Path) -> RepositoryLocation {
    git.open(path).unwrap()
}

fn local_value(directory: &Path, key: &str) -> Option<String> {
    let (code, output, _) = try_run(directory, &["config", "--local", "--get", key], false);
    (code == 0).then(|| output.trim().to_string())
}

/// The signatures of the index extensions (a plain search for the two this test looks for: "UNTR" and "FSMN").
fn extensions(checkout: &Path) -> Vec<&'static str> {
    let index = run(checkout, &["rev-parse", "--path-format=absolute", "--git-path", "index"]);
    let data = std::fs::read(index.trim()).expect("the index can be read");
    ["UNTR", "FSMN"]
        .into_iter()
        .filter(|signature| data.windows(4).any(|window| window == signature.as_bytes()))
        .collect()
}

/// A status with optional locks allowed: Git starts the worktree's daemon (core.fsmonitor=true).
fn start_daemon(checkout: &Path) {
    let (code, _, error) = try_run(checkout, &["status", "--porcelain"], true);
    assert!(code == 0, "{error}");
}

fn daemon_running(checkout: &Path) -> bool {
    DAEMON_PLATFORM && checkout.is_dir() && try_run(checkout, &["fsmonitor--daemon", "status"], false).0 == 0
}

fn stop_daemon(checkout: &Path) {
    if DAEMON_PLATFORM && checkout.is_dir() {
        try_run(checkout, &["fsmonitor--daemon", "stop"], false);
    }
}

/// Stops the daemons of these checkouts when the test ends, however it ends.
struct Daemons(Vec<PathBuf>);

impl Drop for Daemons {
    fn drop(&mut self) {
        for checkout in &self.0 {
            stop_daemon(checkout);
        }
    }
}

fn try_run(directory: &Path, args: &[&str], optional_locks: bool) -> (i32, String, String) {
    let mut command = Command::new(common::git_executable());
    command.current_dir(directory).args(args).env("LC_ALL", "C");
    if !optional_locks {
        command.env("GIT_OPTIONAL_LOCKS", "0");
    }
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let output = command.output().expect("start git");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn names(directory: &Path, except: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != except)
        .collect();
    names.sort();
    names
}

fn global_config() -> String {
    let home = std::env::var("HOME").expect("the harness sets HOME");
    std::fs::read_to_string(Path::new(&home).join(".gitconfig")).unwrap()
}

fn is_git_error<T: std::fmt::Debug>(result: anyhow::Result<T>) -> bool {
    result.is_err_and(|error| error.downcast_ref::<GitError>().is_some())
}

fn platform(has_daemon: bool, git: Option<((u32, u32, u32), bool)>) -> SpeedUpPlatform {
    SpeedUpPlatform { has_file_monitor_daemon: has_daemon, git, ..Default::default() }
}

#[test]
fn the_version_line_is_the_first_line_git_version_prints() {
    let git = common::git();
    let line = git.read_version().unwrap();
    let rest = line.strip_prefix("git version ").expect("starts with the marker");
    assert!(rest.split('.').take(2).all(|part| !part.is_empty() && part.chars().next().unwrap().is_ascii_digit()));
    assert!(!line.contains('\n'));
    assert_eq!(line, line.trim());
}

#[test]
fn read_reports_support_and_the_local_values_without_writing() {
    let sandbox = Sandbox::new("read_reports_support_and_the_local_values_without_writing");
    let repo = init_with_commit(&sandbox, "repo");
    let git = common::git();
    let location = open(&git, &repo);
    let cancel = Cancel::new();
    let config = std::fs::read_to_string(repo.join(".git").join("config")).unwrap();

    let state = git.read_speed_up(&location, &cancel).unwrap();
    assert!(!state.file_monitor_on);
    assert!(!state.untracked_cache_on);
    assert!(!state.is_on());
    if cfg!(windows) {
        assert!(state.file_monitor_supported, "{:?}", state.file_monitor_unavailable);
    }
    if cfg!(target_os = "linux") {
        assert_eq!(state.file_monitor_unavailable.as_deref(), Some("Git's file monitor runs on Windows and macOS."));
    }
    assert_eq!(std::fs::read_to_string(repo.join(".git").join("config")).unwrap(), config);
    assert_eq!(names(&repo, ".git"), ["a.txt"]);

    run(&repo, &["config", "core.untrackedCache", "true"]);
    run(&repo, &["config", "core.fsmonitor", "C:/tools/watchman-hook"]);
    let state = git.read_speed_up(&location, &cancel).unwrap();
    assert!(state.untracked_cache_on);
    assert!(state.custom_file_monitor);
    assert!(!state.file_monitor_on);
    assert!(state.is_on());
}

#[test]
fn apply_sets_the_local_keys_and_writes_the_caches_and_remove_takes_them_out() {
    let sandbox = Sandbox::new("apply_sets_the_local_keys_and_writes_the_caches_and_remove_takes_them_out");
    let repo = init_with_commit(&sandbox, "repo");
    sandbox.write(&repo, "build/output.txt", "untracked\n");
    let git = common::git();
    let location = open(&git, &repo);
    let cancel = Cancel::new();
    let global = global_config();
    let _daemons = Daemons(vec![repo.clone()]);

    let state = git.read_speed_up(&location, &cancel).unwrap();
    let applied = git.apply_speed_up(&location, &cancel).unwrap();

    assert_eq!(
        applied,
        GitSpeedUpResult { file_monitor: state.file_monitor_supported, untracked_cache: true, submodules: 0 }
    );
    assert_eq!(local_value(&repo, "core.untrackedCache").as_deref(), Some("true"));
    assert_eq!(local_value(&repo, "core.fsmonitor"), state.file_monitor_supported.then(|| "true".to_string()));
    let found = extensions(&repo);
    assert!(found.contains(&"UNTR"));
    assert_eq!(found.contains(&"FSMN"), state.file_monitor_supported);
    assert_eq!(daemon_running(&repo), state.file_monitor_supported);
    assert!(git.read_speed_up(&location, &cancel).unwrap().is_on());
    // Never the global or system configuration; the working tree keeps only its own files.
    assert_eq!(global_config(), global);
    assert_eq!(names(&repo, ".git"), ["a.txt", "build"]);

    git.remove_speed_up(&location, &cancel).unwrap();

    assert_eq!(local_value(&repo, "core.untrackedCache"), None);
    assert_eq!(local_value(&repo, "core.fsmonitor"), None);
    assert!(!extensions(&repo).contains(&"UNTR"));
    assert!(!extensions(&repo).contains(&"FSMN"));
    assert!(!daemon_running(&repo));
    assert!(!git.read_speed_up(&location, &cancel).unwrap().is_on());
    assert_eq!(global_config(), global);
    assert!(lock_files(&repo.join(".git")).is_empty());
}

fn lock_files(directory: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(lock_files(&path));
        } else if path.extension().is_some_and(|extension| extension == "lock") {
            found.push(path);
        }
    }
    found
}

#[test]
fn initialized_submodules_get_the_settings_in_their_own_configuration() {
    let sandbox = Sandbox::new("initialized_submodules_get_the_settings_in_their_own_configuration");
    let library = init_with_commit(&sandbox, "library");
    let manual = init_with_commit(&sandbox, "manual");
    let nested = init_with_commit(&sandbox, "nested");
    let allow = ["-c", "protocol.file.allow=always"];
    let with_allow =
        |rest: &[&str]| -> Vec<String> { allow.iter().chain(rest.iter()).map(|a| a.to_string()).collect() };
    let run_allowed = |directory: &Path, rest: &[&str]| {
        let args = with_allow(rest);
        run(directory, &args.iter().map(String::as_str).collect::<Vec<_>>())
    };
    run_allowed(&library, &["submodule", "add", "--quiet", nested.to_str().unwrap(), "deps/nested"]);
    run(&library, &["commit", "--quiet", "-m", "Add nested"]);
    let repo = init_with_commit(&sandbox, "orchard");
    run_allowed(&repo, &["submodule", "add", "--quiet", library.to_str().unwrap(), "vendor/library"]);
    run_allowed(&repo, &["submodule", "add", "--quiet", manual.to_str().unwrap(), "vendor/manual"]);
    run_allowed(&repo, &["submodule", "update", "--init", "--recursive", "--quiet"]);
    run(&repo, &["commit", "--quiet", "-m", "Add submodules"]);
    // vendor/manual is declared but not initialized: its folder belongs to the superproject.
    run(&repo, &["submodule", "deinit", "--quiet", "--force", "vendor/manual"]);
    let library_checkout = repo.join("vendor").join("library");
    let nested_checkout = library_checkout.join("deps").join("nested");
    let manual_config = repo.join(".git").join("modules").join("vendor").join("manual").join("config");
    let manual_before = std::fs::read_to_string(&manual_config).unwrap();
    let git = common::git();
    let location = open(&git, &repo);
    let cancel = Cancel::new();
    let checkouts = [repo.clone(), library_checkout.clone(), nested_checkout.clone()];
    let _daemons = Daemons(checkouts.to_vec());

    let supported = git.read_speed_up(&location, &cancel).unwrap().file_monitor_supported;
    let applied = git.apply_speed_up(&location, &cancel).unwrap();

    assert_eq!(applied.submodules, 2);
    for checkout in &checkouts {
        assert_eq!(local_value(checkout, "core.untrackedCache").as_deref(), Some("true"));
        assert_eq!(local_value(checkout, "core.fsmonitor"), supported.then(|| "true".to_string()));
    }
    // Each in its own configuration file, never the superproject's for the submodule.
    let own = std::fs::read_to_string(repo.join(".git").join("modules").join("vendor").join("library").join("config"))
        .unwrap();
    assert!(own.to_lowercase().contains("untrackedcache = true"));
    let shared = std::fs::read_to_string(repo.join(".git").join("config")).unwrap();
    assert_eq!(shared.to_lowercase().matches("untrackedcache").count(), 1);
    assert_eq!(std::fs::read_to_string(&manual_config).unwrap(), manual_before);
    assert_eq!(std::fs::read_dir(repo.join("vendor").join("manual")).unwrap().count(), 0);

    git.remove_speed_up(&location, &cancel).unwrap();

    for checkout in &checkouts {
        assert_eq!(local_value(checkout, "core.untrackedCache"), None);
        assert_eq!(local_value(checkout, "core.fsmonitor"), None);
        assert!(!daemon_running(checkout));
    }
    assert_eq!(std::fs::read_to_string(&manual_config).unwrap(), manual_before);
}

/// Git's trace2 counters of a status's untracked-files scan: folders visited, and folders opened again (`opendir`,
/// only reported while an untracked cache is in use). The first process's scan counts.
#[derive(Debug)]
struct ScanCounters {
    visited: u64,
    opendir: Option<u64>,
}

fn directory_reads(sandbox: &Sandbox, directory: &Path, args: &[&str]) -> ScanCounters {
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let trace = sandbox.path(&[&format!("trace2-{}.txt", COUNTER.fetch_add(1, Ordering::Relaxed))]);
    // Per process, never process-wide; GIT_OPTIONAL_LOCKS=0 as the refresh runs it (the harness sets it).
    common::run_with(&[("GIT_TRACE2_PERF", trace.to_str().unwrap())], directory, args);
    let text = std::fs::read_to_string(&trace).unwrap();
    let lines: Vec<&str> =
        text.lines().filter(|line| line.contains("| data ") && line.contains("read_directo")).collect();
    let counter = |name: &str| -> Option<u64> {
        let marker = format!(".{name}:");
        lines.iter().find_map(|line| {
            let line = line.trim_end();
            let at = line.rfind(&marker)?;
            line[at + marker.len()..].parse().ok()
        })
    };
    ScanCounters { visited: counter("directories-visited").unwrap_or(0), opendir: counter("opendir") }
}

fn set_folder_time(folder: &Path, time: std::time::SystemTime) {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_WRITE_ATTRIBUTES, and FILE_FLAG_BACKUP_SEMANTICS to open a folder.
        options.access_mode(0x100).custom_flags(0x0200_0000);
    }
    #[cfg(not(windows))]
    options.read(true);
    options.open(folder).unwrap().set_modified(time).unwrap();
}

fn folders(root: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(root).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() && entry.file_name() != ".git" {
            found.push(path.clone());
            folders(&path, found);
        }
    }
}

#[test]
fn after_the_warm_up_the_refresh_and_the_submodule_read_use_the_untracked_cache() {
    // the command route and `try_run` read the installed system configuration: so does what prepares the repository
    common::keep_system_config();
    let sandbox = Sandbox::new("after_the_warm_up_the_refresh_and_the_submodule_read_use_the_untracked_cache");
    let library = init_with_commit(&sandbox, "library");
    let repo = init_with_commit(&sandbox, "orchard");
    run(
        &repo,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--quiet",
            library.to_str().unwrap(),
            "vendor/library",
        ],
    );
    run(&repo, &["commit", "--quiet", "-m", "Add library"]);
    let submodule = repo.join("vendor").join("library");
    for index in 0..12 {
        sandbox.write(&repo, &format!("build/out{index}/result.txt"), "built\n");
        sandbox.write(&submodule, &format!("scratch/notes{index}/draft.txt"), "draft\n");
    }
    // Git re-reads a folder whose time is not older than the index (racy); these were written a moment ago.
    let past = std::time::SystemTime::now() - Duration::from_secs(5 * 60);
    let mut all = vec![repo.clone()];
    folders(&repo, &mut all);
    for folder in &all {
        set_folder_time(folder, past);
    }
    let git = common::git();
    // The untracked cache alone: no file monitor daemon in this test.
    git.set_speed_up(platform(false, None));
    let location = open(&git, &repo);
    // The refresh's own command in this repository (no submodule ignore rules: not recursive).
    let refresh = status_arguments(!git.can_leave_submodule_content(&location));
    assert!(refresh.contains(&"--ignore-submodules=dirty"));

    let before = directory_reads(&sandbox, &repo, refresh);
    let before_submodule = directory_reads(&sandbox, &submodule, &SUBMODULE_STATUS_ARGUMENTS);
    assert!(before.visited > 0 && before.opendir.is_none(), "no untracked cache yet: {before:?}");
    assert!(
        before_submodule.visited > 0 && before_submodule.opendir.is_none(),
        "no untracked cache yet: {before_submodule:?}"
    );

    git.apply_speed_up(&location, &Cancel::new()).unwrap();

    // The refresh never writes the index: what the warm-up stored is what it finds, in the same untracked mode.
    let after = directory_reads(&sandbox, &repo, refresh);
    let after_submodule = directory_reads(&sandbox, &submodule, &SUBMODULE_STATUS_ARGUMENTS);
    assert!(after.opendir == Some(0), "the refresh reads no folder again: {after:?} (before {before:?})");
    assert!(
        after_submodule.opendir == Some(0),
        "the submodule read reads no folder again: {after_submodule:?} (before {before_submodule:?})"
    );
    // A second refresh finds the same cache.
    assert_eq!(directory_reads(&sandbox, &repo, refresh).opendir, Some(0));
}

#[test]
fn a_folder_that_is_not_a_checkout_top_or_a_bare_repository_is_refused_without_writing() {
    let sandbox = Sandbox::new("a_folder_that_is_not_a_checkout_top_or_a_bare_repository_is_refused_without_writing");
    let plain = sandbox.path(&["plain"]);
    std::fs::create_dir_all(&plain).unwrap();
    let repo = init_with_commit(&sandbox, "repo");
    let inside = repo.join("docs");
    std::fs::create_dir_all(&inside).unwrap();
    let bare = sandbox.path(&["bare.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", bare.to_str().unwrap()]);
    let config = std::fs::read_to_string(repo.join(".git").join("config")).unwrap();
    let git = common::git();
    let cancel = Cancel::new();

    assert!(is_git_error(git.open(&plain)));
    let location = |git_directory: PathBuf, worktree: PathBuf| RepositoryLocation {
        common_directory: git_directory.clone(),
        git_directory,
        worktree_path: Some(worktree),
        is_bare: false,
    };
    for location in
        [location(plain.join(".git"), plain.clone()), location(repo.join(".git"), inside.clone()), open(&git, &bare)]
    {
        assert!(is_git_error(git.read_speed_up(&location, &cancel)), "{location:?}");
        assert!(is_git_error(git.apply_speed_up(&location, &cancel)), "{location:?}");
        assert!(is_git_error(git.remove_speed_up(&location, &cancel)), "{location:?}");
    }
    assert_eq!(std::fs::read_to_string(repo.join(".git").join("config")).unwrap(), config);
    assert_eq!(local_value(&bare, "core.untrackedCache"), None);
    assert_eq!(std::fs::read_dir(&plain).unwrap().count(), 0);
}

fn without_a_file_monitor_only_the_untracked_cache_is_turned_on(simulated: &str) {
    let sandbox = Sandbox::new(&format!("without_a_file_monitor_only_the_untracked_cache_is_turned_on_{simulated}"));
    let repo = init_with_commit(&sandbox, "repo");
    let git = common::git();
    git.set_speed_up(match simulated {
        "linux" => platform(false, None),
        "old-git" => platform(true, Some(((2, 36, 1), true))),
        _ => platform(true, Some(((2, 46, 0), false))),
    });
    let location = open(&git, &repo);
    let cancel = Cancel::new();
    let _daemons = Daemons(vec![repo.clone()]);

    let state = git.read_speed_up(&location, &cancel).unwrap();
    assert!(!state.file_monitor_supported);
    assert_eq!(
        state.file_monitor_unavailable.as_deref(),
        Some(match simulated {
            "linux" => "Git's file monitor runs on Windows and macOS.",
            "old-git" => "Git's file monitor needs Git 2.37 or later (this is 2.36.1).",
            _ => "This Git was built without its file monitor.",
        })
    );

    let applied = git.apply_speed_up(&location, &cancel).unwrap();

    assert_eq!(applied, GitSpeedUpResult { file_monitor: false, untracked_cache: true, submodules: 0 });
    assert_eq!(local_value(&repo, "core.untrackedCache").as_deref(), Some("true"));
    assert_eq!(local_value(&repo, "core.fsmonitor"), None);
    assert!(!daemon_running(&repo));
    assert!(git.read_speed_up(&location, &cancel).unwrap().is_on());
}

#[test]
fn without_a_file_monitor_on_linux_only_the_untracked_cache_is_turned_on() {
    without_a_file_monitor_only_the_untracked_cache_is_turned_on("linux");
}

#[test]
fn without_a_file_monitor_on_old_git_only_the_untracked_cache_is_turned_on() {
    without_a_file_monitor_only_the_untracked_cache_is_turned_on("old-git");
}

#[test]
fn without_a_file_monitor_in_a_build_without_the_daemon_only_the_untracked_cache_is_turned_on() {
    without_a_file_monitor_only_the_untracked_cache_is_turned_on("no-daemon-build");
}

#[test]
fn on_a_network_drive_the_file_monitor_is_skipped_and_the_untracked_cache_follows_gits_test() {
    let sandbox =
        Sandbox::new("on_a_network_drive_the_file_monitor_is_skipped_and_the_untracked_cache_follows_gits_test");
    let repo = init_with_commit(&sandbox, "repo");
    let git = common::git();
    let tested: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let passes = Arc::new(AtomicBool::new(false));
    git.set_speed_up(SpeedUpPlatform {
        has_file_monitor_daemon: true,
        git: Some(((2, 46, 0), true)),
        is_network_path: Arc::new(|_| true),
        untracked_cache_test: Some({
            let (tested, passes) = (tested.clone(), passes.clone());
            Arc::new(move |path: &Path| {
                tested.lock().unwrap().push(path.to_path_buf());
                passes.load(Ordering::SeqCst)
            })
        }),
    });
    let location = open(&git, &repo);
    let cancel = Cancel::new();
    let _daemons = Daemons(vec![repo.clone()]);

    assert_eq!(
        git.read_speed_up(&location, &cancel).unwrap().file_monitor_unavailable.as_deref(),
        Some("Git's file monitor does not run on a network drive.")
    );
    assert!(tested.lock().unwrap().is_empty());

    assert_eq!(
        git.apply_speed_up(&location, &cancel).unwrap(),
        GitSpeedUpResult { file_monitor: false, untracked_cache: false, submodules: 0 }
    );
    assert_eq!(tested.lock().unwrap().len(), 1);
    assert_eq!(local_value(&repo, "core.untrackedCache"), None);
    assert_eq!(local_value(&repo, "core.fsmonitor"), None);

    passes.store(true, Ordering::SeqCst);
    assert_eq!(
        git.apply_speed_up(&location, &cancel).unwrap(),
        GitSpeedUpResult { file_monitor: false, untracked_cache: true, submodules: 0 }
    );
    assert_eq!(local_value(&repo, "core.untrackedCache").as_deref(), Some("true"));
    assert_eq!(local_value(&repo, "core.fsmonitor"), None);
}

#[test]
fn a_file_monitor_hook_the_user_configured_is_kept() {
    let sandbox = Sandbox::new("a_file_monitor_hook_the_user_configured_is_kept");
    let repo = init_with_commit(&sandbox, "repo");
    let hook = ".git/hooks/query-watchman";
    run(&repo, &["config", "core.fsmonitor", hook]);
    let git = common::git();
    let location = open(&git, &repo);
    let cancel = Cancel::new();
    let _daemons = Daemons(vec![repo.clone()]);

    git.set_speed_up(platform(true, Some(((2, 46, 0), true))));
    // The hook does not exist: Git treats a missing hook as "no file monitor" and the status still succeeds.
    let applied = git.apply_speed_up(&location, &cancel).unwrap();
    assert!(applied.file_monitor);
    assert_eq!(local_value(&repo, "core.fsmonitor").as_deref(), Some(hook));
    assert_eq!(local_value(&repo, "core.untrackedCache").as_deref(), Some("true"));

    git.remove_speed_up(&location, &cancel).unwrap();
    assert_eq!(local_value(&repo, "core.fsmonitor").as_deref(), Some(hook));
    assert_eq!(local_value(&repo, "core.untrackedCache"), None);
}

#[test]
fn a_worktree_whose_file_monitor_runs_can_be_deleted() {
    if !DAEMON_PLATFORM {
        return; // C#: Assert.Skip("Git's file monitor daemon runs on Windows and macOS.")
    }
    let sandbox = Sandbox::new("a_worktree_whose_file_monitor_runs_can_be_deleted");
    let repo = init_with_commit(&sandbox, "repo");
    let linked = sandbox.path(&["orchard-review"]);
    run(&repo, &["worktree", "add", "--quiet", "-b", "review", linked.to_str().unwrap()]);
    run(&repo, &["config", "core.fsmonitor", "true"]);
    let _daemons = Daemons(vec![linked.clone(), repo.clone()]);

    start_daemon(&linked);
    assert!(daemon_running(&linked));
    let git = common::git();
    let location = open(&git, &repo);
    let tree = git.worktrees(&location).unwrap().into_iter().find(|item| !item.is_main).unwrap();

    git.remove_worktree(&location, &tree).unwrap();

    assert!(!linked.exists());
    assert_eq!(git.worktrees(&location).unwrap().len(), 1);
}

#[test]
fn a_worktree_whose_file_monitor_runs_can_be_moved_and_its_daemon_is_stopped_first() {
    if !DAEMON_PLATFORM {
        return; // C#: Assert.Skip("Git's file monitor daemon runs on Windows and macOS.")
    }
    let sandbox = Sandbox::new("a_worktree_whose_file_monitor_runs_can_be_moved_and_its_daemon_is_stopped_first");
    let repo = init_with_commit(&sandbox, "repo");
    let linked = sandbox.path(&["orchard-review"]);
    let moved = sandbox.path(&["moved", "orchard-review"]);
    std::fs::create_dir_all(sandbox.path(&["moved"])).unwrap();
    run(&repo, &["worktree", "add", "--quiet", "-b", "review", linked.to_str().unwrap()]);
    run(&repo, &["config", "core.fsmonitor", "true"]);
    let _daemons = Daemons(vec![moved.clone(), linked.clone(), repo.clone()]);

    start_daemon(&linked);
    assert!(daemon_running(&linked));
    let git = common::git();
    let location = open(&git, &repo);
    let tree = git.worktrees(&location).unwrap().into_iter().find(|item| !item.is_main).unwrap();

    git.move_worktree(&location, &tree, &moved).unwrap();

    assert!(!linked.exists());
    assert!(moved.join("a.txt").is_file());
    // Without the stop Git's daemon would still be watching the moved worktree.
    assert!(!daemon_running(&moved));
}

#[test]
fn a_commit_that_waits_behind_a_speed_up_is_counted_until_the_speed_up_ends() {
    let sandbox = Sandbox::new("a_commit_that_waits_behind_a_speed_up_is_counted_until_the_speed_up_ends");
    let repo = init_with_commit(&sandbox, "repo");
    let git = common::git();
    let (inside_sender, inside) = mpsc::channel::<()>();
    let (release_sender, release) = mpsc::channel::<()>();
    let inside_sender = Mutex::new(inside_sender);
    let release = Mutex::new(release);
    // A network drive runs the untracked-cache test inside the write lock: here it waits until released.
    git.set_speed_up(SpeedUpPlatform {
        has_file_monitor_daemon: false,
        is_network_path: Arc::new(|_| true),
        untracked_cache_test: Some(Arc::new(move |_| {
            let _ = inside_sender.lock().unwrap().send(());
            release.lock().unwrap().recv_timeout(Duration::from_secs(120)).is_ok()
        })),
        ..Default::default()
    });
    let location = open(&git, &repo);
    let _daemons = Daemons(vec![repo.clone()]);

    std::thread::scope(|scope| {
        let applying = scope.spawn(|| git.apply_speed_up(&location, &Cancel::new()).unwrap());
        inside.recv_timeout(Duration::from_secs(60)).expect("the speed-up reached its untracked-cache test");
        assert_eq!(git.writes_waiting_behind(&location, SPEED_UP_WRITE), 0);

        sandbox.write(&repo, "a.txt", "changed\n");
        let commit = scope.spawn(|| {
            let change = Change {
                path: "a.txt".into(),
                old_path: None,
                index_code: '.',
                worktree_code: 'M',
                is_untracked: false,
                is_unmerged: false,
                is_submodule: false,
                changed_inside: false,
                commit_moved: false,
                head_object: None,
                index_object: None,
            };
            git.stage(&location, &[change]).unwrap();
            git.commit(&location, "Change a", None, None, &Cancel::new()).unwrap();
        });
        let clock = Instant::now();
        while git.writes_waiting_behind(&location, SPEED_UP_WRITE) == 0 && clock.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(git.writes_waiting_behind(&location, SPEED_UP_WRITE), 1);
        assert_eq!(git.writes_waiting_behind(&location, "another write"), 0);
        assert!(!commit.is_finished());

        release_sender.send(()).unwrap();
        let result = applying.join().unwrap();
        commit.join().unwrap();
        assert!(result.untracked_cache);
        assert_eq!(git.writes_waiting_behind(&location, SPEED_UP_WRITE), 0);
    });
    assert_eq!(run(&repo, &["log", "-1", "--format=%s"]).trim(), "Change a");
}

#[test]
fn stopping_a_file_monitor_that_does_not_run_is_quiet() {
    let sandbox = Sandbox::new("stopping_a_file_monitor_that_does_not_run_is_quiet");
    let repo = init_with_commit(&sandbox, "repo");
    let git = common::git();
    git.stop_file_monitor(&repo);
    git.stop_file_monitor(&sandbox.path(&["missing"]));
    assert!(!daemon_running(&repo));
}
