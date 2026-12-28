//! Git's speed-ups for large working trees, as one checkout's local configuration has them: the built-in file monitor
//! (`core.fsmonitor=true`, a daemon per worktree; Windows and macOS, Git 2.37 or later, not on a network drive) and
//! the untracked cache (`core.untrackedCache=true`). Port of `GitRepository.SpeedUp.cs`.

use crate::cancel::Cancel;
use crate::model::*;
use crate::parse::lines;
use crate::process::{RunOptions, full_path, git_error};
use crate::repository::same_text;
use crate::submodules::{SUBMODULE_STATUS_ARGUMENTS, trim_separator};
use crate::write_guard::WriteKind;
use crate::{Git, GitVersion};
use anyhow::Result;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

/// The holder name of speed-up writes (`Git::writes_waiting_behind`). C#: `SpeedUpWrite`.
pub const SPEED_UP_WRITE: &str = "speed-up";

/// The first Git with the built-in file monitor daemon (Windows and macOS). C#: `FileMonitorMinimumVersion`.
pub const FILE_MONITOR_MINIMUM_VERSION: GitVersion = (2, 37, 0);

/// A check of a folder (a network path, the untracked-cache test) that tests replace.
pub type PathTest = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// Where Git's file monitor can run and how the untracked cache is checked. Tests replace it (`Git::set_speed_up`) to
/// simulate another platform, an older Git or a network drive. C#: `SpeedUpPlatform`.
#[derive(Clone)]
pub struct SpeedUpPlatform {
    /// The OS has Git's built-in file monitor daemon (Windows and macOS; Linux has none).
    pub has_file_monitor_daemon: bool,
    /// Replaces the version and build features the selected Git reports (tests): the version and the daemon feature.
    pub git: Option<(GitVersion, bool)>,
    /// The path is on a network drive or share (Git refuses its file monitor there).
    pub is_network_path: PathTest,
    /// Replaces `git update-index --test-untracked-cache` (tests). The real test takes about 14 s (it waits between
    /// mtime probes), so it runs only where directory times are in doubt: a working tree on a network drive.
    pub untracked_cache_test: Option<PathTest>,
}

impl Default for SpeedUpPlatform {
    fn default() -> Self {
        SpeedUpPlatform {
            has_file_monitor_daemon: cfg!(windows) || cfg!(target_os = "macos"),
            git: None,
            is_network_path: Arc::new(is_network_path),
            untracked_cache_test: None,
        }
    }
}

impl std::fmt::Debug for SpeedUpPlatform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpeedUpPlatform")
            .field("has_file_monitor_daemon", &self.has_file_monitor_daemon)
            .field("git", &self.git)
            .finish_non_exhaustive()
    }
}

/// The platform checks and the Git build read once (C#: `SpeedUp` and `_gitBuild`).
#[derive(Default)]
pub(crate) struct SpeedUpState {
    platform: RwLock<SpeedUpPlatform>,
    build: Mutex<Option<(GitVersion, bool)>>,
}

/// A token that cancels itself after a time (C#: `new CancellationTokenSource(TimeSpan)`). Dropping it before then ends
/// its timer thread.
struct TimeLimit {
    cancel: Cancel,
    _end: Sender<()>,
}

impl TimeLimit {
    fn new(limit: Duration) -> TimeLimit {
        let cancel = Cancel::new();
        let (end, ended) = mpsc::channel::<()>();
        let timer = cancel.clone();
        std::thread::spawn(move || {
            // Disconnected means the limit was dropped in time.
            if ended.recv_timeout(limit) == Err(mpsc::RecvTimeoutError::Timeout) {
                timer.cancel();
            }
        });
        TimeLimit { cancel, _end: end }
    }

    fn cancel(&self) -> &Cancel {
        &self.cancel
    }
}

fn version_text(version: GitVersion) -> String {
    format!("{}.{}.{}", version.0, version.1, version.2)
}

/// The values of `core.fsmonitor` and `core.untrackedCache` in the local configuration (`None`: unset).
struct SpeedUpValues {
    file_monitor: Option<bool>,
    custom_file_monitor: bool,
    untracked_cache: Option<bool>,
}

impl Git {
    /// Replaces the platform checks of the speed-ups (tests simulate another platform, an older Git or a network
    /// drive). C#: the internal `SpeedUp` property.
    pub fn set_speed_up(&self, platform: SpeedUpPlatform) {
        *self.inner.state.speed_up.platform.write().unwrap() = platform;
    }

    fn speed_up_platform(&self) -> SpeedUpPlatform {
        self.inner.state.speed_up.platform.read().unwrap().clone()
    }

    /// "Speed up Git" turns on Git's own file monitor and untracked cache, which only a Git program can run: the
    /// built-in engine refuses before it asks for one.
    fn no_speed_up_in_native(&self) -> Result<()> {
        self.no_command_route("use Speed up Git", || {
            "it sets up Git's file monitor and untracked cache, which Simple Git Desktop does not run".to_string()
        })
    }

    /// Reads whether the speed-ups can run for `checkout` and whether its local configuration has them on. A read:
    /// nothing is written and no test runs in the working tree. C#: `ReadSpeedUpAsync`.
    pub fn read_speed_up(&self, checkout: &RepositoryLocation, cancel: &Cancel) -> Result<GitSpeedUpState> {
        self.no_speed_up_in_native()?;
        let worktree = self.require_top_level(checkout, cancel)?;
        let unavailable = self.file_monitor_unavailable(&worktree, cancel)?;
        let values = self.read_speed_up_values(&worktree, cancel)?;
        Ok(GitSpeedUpState {
            file_monitor_supported: unavailable.is_none(),
            file_monitor_unavailable: unavailable,
            file_monitor_on: values.file_monitor == Some(true),
            custom_file_monitor: values.custom_file_monitor,
            untracked_cache_on: values.untracked_cache == Some(true),
        })
    }

    /// Turns the speed-ups on for `checkout`: `git config --local core.untrackedCache true` and, where Git's file
    /// monitor can run, `git config --local core.fsmonitor true`, in the repository and in each initialized
    /// submodule's own configuration. A file monitor hook the user configured is kept. Then one status with optional
    /// locks allowed writes the caches into the index (and starts the file monitor). The global and system
    /// configuration are never touched. Runs under the repository's write lock. C#: `ApplySpeedUpAsync`.
    pub fn apply_speed_up(&self, checkout: &RepositoryLocation, cancel: &Cancel) -> Result<GitSpeedUpResult> {
        self.no_speed_up_in_native()?;
        self.in_write_lock(checkout, WriteKind::ApplySpeedUp, cancel, Some(SPEED_UP_WRITE), || {
            cancel.check()?;
            let worktree = self.require_top_level(checkout, cancel)?;
            let platform = self.speed_up_platform();
            let file_monitor = self.file_monitor_unavailable(&worktree, cancel)?.is_none();
            let untracked_cache =
                !(platform.is_network_path)(&worktree) || self.test_untracked_cache(&worktree, cancel)?;
            let submodules = self.populated_submodules(&worktree, cancel, 0)?;
            let mut monitor_on = false;
            for directory in std::iter::once(&worktree).chain(submodules.iter()) {
                let values = self.read_speed_up_values(directory, cancel)?;
                if file_monitor && !values.custom_file_monitor && values.file_monitor != Some(true) {
                    self.set_local(directory, "core.fsmonitor", "true")?;
                }
                if untracked_cache && values.untracked_cache != Some(true) {
                    self.set_local(directory, "core.untrackedCache", "true")?;
                }
                if *directory == worktree {
                    monitor_on = values.custom_file_monitor || file_monitor;
                }
            }
            self.warm_up_status(checkout, &worktree, &submodules)?;
            Ok(GitSpeedUpResult { file_monitor: monitor_on, untracked_cache, submodules: submodules.len() })
        })
    }

    /// Turns the speed-ups off for `checkout`: unsets `core.fsmonitor` (unless it names a hook) and
    /// `core.untrackedCache` in the repository and its initialized submodules, drops the caches from their indexes
    /// (`git update-index --no-untracked-cache --no-fsmonitor`; Git's default keeps an untracked cache that is already
    /// there), and stops the file monitor daemons of the repository's worktrees and those submodules.
    /// C#: `RemoveSpeedUpAsync`.
    pub fn remove_speed_up(&self, checkout: &RepositoryLocation, cancel: &Cancel) -> Result<()> {
        self.no_speed_up_in_native()?;
        self.in_write_lock(checkout, WriteKind::RemoveSpeedUp, cancel, Some(SPEED_UP_WRITE), || {
            cancel.check()?;
            let worktree = self.require_top_level(checkout, cancel)?;
            let submodules = self.populated_submodules(&worktree, cancel, 0)?;
            for directory in std::iter::once(&worktree).chain(submodules.iter()) {
                let values = self.read_speed_up_values(directory, cancel)?;
                let mut changed = false;
                if values.file_monitor == Some(true) {
                    changed |= self.unset_local(directory, "core.fsmonitor")?;
                }
                if values.untracked_cache == Some(true) {
                    changed |= self.unset_local(directory, "core.untrackedCache")?;
                }
                if changed {
                    let args: &[&str] = if values.custom_file_monitor {
                        &["update-index", "--no-untracked-cache"]
                    } else {
                        &["update-index", "--no-untracked-cache", "--no-fsmonitor"]
                    };
                    self.run_mutation(directory, &args.iter().map(|a| a.to_string()).collect::<Vec<_>>(), false, None)?;
                }
            }
            if !self.speed_up_platform().has_file_monitor_daemon {
                return Ok(());
            }
            let worktrees = self.worktrees(checkout)?;
            let text = |path: &Path| path.to_string_lossy().into_owned();
            let mut directories: Vec<PathBuf> = vec![worktree.clone()];
            directories.extend(
                worktrees
                    .iter()
                    .filter(|tree| !tree.is_bare && !tree.is_prunable)
                    .map(|tree| tree.path.clone())
                    .filter(|path| !same_text(&text(&full_path(path)), &text(&worktree))),
            );
            directories.extend(submodules);
            for directory in directories {
                self.stop_file_monitor(&directory);
            }
            Ok(())
        })
    }

    /// Under the built-in engine: whether the checkout is on a network drive (the watcher cannot serve it), and Git's
    /// own speed-ups in the repository's configuration file (`git config --local`; a file monitor hook is not Git's
    /// own and is not counted). A read of one file; nothing runs in the working tree.
    pub fn read_native_refresh(&self, checkout: &RepositoryLocation) -> Result<NativeRefreshState> {
        let network_drive = checkout.worktree_path.as_deref().is_some_and(is_network_path);
        let path = checkout.common_directory.join("config");
        // Git's boolean reading (a key without a value is true); a hook path is not a boolean
        let on = |config: &git2::Config, key: &str| config.get_bool(key).unwrap_or(false);
        let (git_file_monitor, git_untracked_cache) = match path.exists() {
            true => {
                let config = git2::Config::open(&path).map_err(|e| crate::native_write::fatal(&e))?;
                (on(&config, "core.fsmonitor"), on(&config, "core.untrackedCache"))
            }
            false => (false, false),
        };
        Ok(NativeRefreshState { network_drive, git_file_monitor, git_untracked_cache })
    }

    /// Repository settings' "Turn off" under the built-in engine: removes `core.fsmonitor` and `core.untrackedCache`
    /// from the repository's configuration file where they are on, as `git config --local --unset-all` does for each
    /// (the file is edited as text under `config.lock`, so it comes out as Git leaves it: a section left empty goes,
    /// every other byte stays), under the repository's write lock. A file monitor hook is left. The index's caches are
    /// not rewritten here: the engine's next index write leaves them out, and Git, with the keys gone, builds none
    /// again.
    pub fn turn_off_git_speed_ups(&self, checkout: &RepositoryLocation, cancel: &Cancel) -> Result<()> {
        use crate::native_write::config_text::{edit_config, unset_all};
        const OPERATION: &str = "turn off Git's speed-ups";
        self.in_write_lock(checkout, WriteKind::TurnOffGitSpeedUps, cancel, Some(SPEED_UP_WRITE), || {
            cancel.check()?;
            // (settings that Git stops at stop this write too, which would open no repository)
            git2::Repository::open(&checkout.git_directory).map_err(|error| crate::native_write::fatal(&error))?;
            let state = self.read_native_refresh(checkout)?;
            let is_on =
                [("core.fsmonitor", state.git_file_monitor), ("core.untrackedcache", state.git_untracked_cache)];
            let keys: Vec<&str> = is_on.into_iter().filter(|(_, on)| *on).map(|(key, _)| key).collect();
            if keys.is_empty() {
                return Ok(());
            }
            // (both in one write: an error is one with nothing changed)
            let mut refused = None;
            edit_config(&checkout.common_directory, OPERATION, |text| {
                let mut edited = None;
                for key in keys {
                    match unset_all(edited.as_deref().unwrap_or(text), key) {
                        Ok(without) => edited = without.or(edited),
                        Err(reason) => {
                            refused = Some(reason);
                            return None;
                        }
                    }
                }
                edited
            })?;
            if let Some(reason) = refused {
                return Err(crate::process::unsupported_error(OPERATION, format!("{reason}; nothing was changed")));
            }
            Ok(())
        })
    }

    /// Stops the file monitor daemon of the worktree at `worktree`, if one runs ("not running" is ignored). Before a
    /// worktree is deleted or moved: on Windows a daemon may hold its folder. C#: `StopFileMonitorAsync`.
    pub fn stop_file_monitor(&self, worktree: &Path) {
        if !self.speed_up_platform().has_file_monitor_daemon || !worktree.is_dir() {
            return;
        }
        // Gives up after 15 seconds, as C# does.
        let limit = TimeLimit::new(Duration::from_secs(15));
        let _ = self.run_cancellable(worktree, &["fsmonitor--daemon", "stop"], Some(limit.cancel()));
    }

    /// The working tree's top folder, or a `GitError`: a bare repository, or a path Git does not see as a checkout's
    /// top. C#: `RequireTopLevelAsync`.
    fn require_top_level(&self, checkout: &RepositoryLocation, cancel: &Cancel) -> Result<PathBuf> {
        self.no_speed_up_in_native()?;
        let Some(worktree) = &checkout.worktree_path else {
            return Err(git_error("A bare repository has no working files to speed up.", -1));
        };
        if !worktree.is_dir() {
            return Err(git_error(format!("The folder {} does not exist.", worktree.display()), -1));
        }
        cancel.check()?;
        let result =
            self.run_cancellable(worktree, &["rev-parse", "--is-inside-work-tree", "--show-prefix"], Some(cancel))?;
        cancel.check()?;
        if result.exit_code != 0 || lines(&result.output) != ["true"] {
            return Err(git_error(
                format!("{} is not the top folder of a Git checkout.", worktree.display()),
                if result.exit_code == 0 { -1 } else { result.exit_code },
            ));
        }
        Ok(trim_separator(&full_path(worktree)))
    }

    /// Why Git's file monitor cannot run for `worktree`, or `None`. C#: `FileMonitorUnavailableAsync`.
    fn file_monitor_unavailable(&self, worktree: &Path, cancel: &Cancel) -> Result<Option<String>> {
        let platform = self.speed_up_platform();
        if !platform.has_file_monitor_daemon {
            return Ok(Some("Git's file monitor runs on Windows and macOS.".to_string()));
        }
        let (version, daemon) = self.git_build(cancel)?;
        if version < FILE_MONITOR_MINIMUM_VERSION {
            return Ok(Some(format!(
                "Git's file monitor needs Git {}.{} or later (this is {}).",
                FILE_MONITOR_MINIMUM_VERSION.0,
                FILE_MONITOR_MINIMUM_VERSION.1,
                version_text(version)
            )));
        }
        if !daemon {
            return Ok(Some("This Git was built without its file monitor.".to_string()));
        }
        if (platform.is_network_path)(worktree) {
            return Ok(Some("Git's file monitor does not run on a network drive.".to_string()));
        }
        Ok(None)
    }

    /// C#: `GitBuildAsync`: the simulated build, or `git version --build-options` (read once, kept unless it failed).
    fn git_build(&self, cancel: &Cancel) -> Result<(GitVersion, bool)> {
        if let Some(simulated) = self.speed_up_platform().git {
            return Ok(simulated);
        }
        let state = &self.inner.state.speed_up;
        let mut build = state.build.lock().unwrap();
        if let Some(read) = *build {
            return Ok(read);
        }
        cancel.check()?;
        // Gives up after 30 seconds, as C# does.
        let limit = TimeLimit::new(Duration::from_secs(30));
        let current = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
        let result = self.run_cancellable(&current, &["version", "--build-options"], Some(limit.cancel()))?;
        result.ensure_success(&[])?;
        let read = parse_git_build(&result.output);
        *build = Some(read);
        Ok(read)
    }

    /// Runs Git's own check that the file system updates directory times as the untracked cache needs.
    /// C#: `TestUntrackedCacheAsync`.
    fn test_untracked_cache(&self, worktree: &Path, cancel: &Cancel) -> Result<bool> {
        if let Some(simulated) = self.speed_up_platform().untracked_cache_test {
            return Ok(simulated(worktree));
        }
        cancel.check()?;
        let result = self.run_write(
            worktree,
            &["update-index".into(), "--test-untracked-cache".into()],
            &RunOptions { cancel: Some(cancel.clone()), ..Default::default() },
        )?;
        Ok(result.exit_code == 0)
    }

    /// The local values of `core.fsmonitor` and `core.untrackedCache` (`None` when unset).
    /// C#: `ReadSpeedUpValuesAsync`.
    fn read_speed_up_values(&self, directory: &Path, cancel: &Cancel) -> Result<SpeedUpValues> {
        cancel.check()?;
        let result = self.run_cancellable(
            directory,
            &["config", "--local", "--null", "--get-regexp", r"^core\.(fsmonitor|untrackedcache)$"],
            Some(cancel),
        )?;
        cancel.check()?;
        result.ensure_success(&[1])?;
        let (mut monitor, mut untracked, mut custom) = (None, None, false);
        for field in result.output.split('\0').filter(|field| !field.is_empty()) {
            let (name, value) = field.split_once('\n').unwrap_or((field, "true"));
            match name {
                "core.fsmonitor" => {
                    // A value that is not a boolean is the path of a hook (Watchman and the like).
                    monitor = parse_boolean(value);
                    custom = monitor.is_none() && !value.trim().is_empty();
                }
                "core.untrackedcache" => untracked = parse_boolean(value),
                _ => {}
            }
        }
        Ok(SpeedUpValues {
            file_monitor: if custom { None } else { monitor },
            custom_file_monitor: custom,
            untracked_cache: untracked,
        })
    }

    fn set_local(&self, directory: &Path, key: &str, value: &str) -> Result<()> {
        let args = ["config", "--local", key, value].map(String::from);
        self.run_mutation(directory, &args, false, None)
    }

    /// Unsets a local key; false when it was not set (Git exits 5). C#: `UnsetLocalAsync`.
    fn unset_local(&self, directory: &Path, key: &str) -> Result<bool> {
        let args = ["config", "--local", "--unset-all", key].map(String::from);
        let result = self.run_write(directory, &args, &RunOptions::default())?;
        result.ensure_success(&[5])?;
        Ok(result.exit_code == 0)
    }

    /// Writes the caches the app's own reads use into the indexes. The refresh never writes the index (no optional
    /// locks), and Git keeps an untracked cache only for the untracked mode it was built with, so this runs exactly
    /// the refresh's commands, with optional locks allowed: the checkout status (`status_arguments`, recursive or not
    /// as the refresh chooses) in the superproject, then the per-submodule read (`SUBMODULE_STATUS_ARGUMENTS`) in each
    /// initialized submodule, each to the end. The superproject's recursion is not relied on: Git passes `-c` options
    /// on to the submodules and would store the wrong mode there. Not cancelled; the output is not used.
    /// C#: `WarmUpStatusAsync`.
    fn warm_up_status(&self, checkout: &RepositoryLocation, worktree: &Path, submodules: &[PathBuf]) -> Result<()> {
        let arguments = crate::status_arguments(!self.can_leave_submodule_content(checkout));
        self.warm_up_command(worktree, &arguments.iter().map(|a| a.to_string()).collect::<Vec<_>>())?;
        let submodule_arguments: Vec<String> = SUBMODULE_STATUS_ARGUMENTS.iter().map(|a| a.to_string()).collect();
        for submodule in submodules {
            self.warm_up_command(submodule, &submodule_arguments)?;
        }
        Ok(())
    }

    fn warm_up_command(&self, directory: &Path, args: &[String]) -> Result<()> {
        match self.run_write(directory, args, &RunOptions::default()) {
            Ok(result) => result.ensure_success(&[]),
            // More output than a view would show: the status itself succeeded.
            Err(error) if error.downcast_ref::<crate::GitError>().is_some_and(|git| git.exit_code == 0) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// The initialized submodules under `worktree` (from `.gitmodules`, nested ones included): those whose folder Git
    /// sees as the top of their own checkout. An uninitialized submodule's folder belongs to the superproject, so
    /// nothing is ever written there. C#: `PopulatedSubmodulesAsync`.
    fn populated_submodules(&self, worktree: &Path, cancel: &Cancel, depth: usize) -> Result<Vec<PathBuf>> {
        if depth > 8 || !worktree.join(".gitmodules").is_file() {
            return Ok(Vec::new());
        }
        cancel.check()?;
        let listed = self
            .run(worktree, &["config", "--file", ".gitmodules", "--null", "--get-regexp", r"^submodule\..*\.path$"])?;
        if listed.exit_code != 0 {
            return Ok(Vec::new());
        }
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let mut prefix = text(worktree);
        prefix.push(std::path::MAIN_SEPARATOR);
        let mut found = Vec::new();
        for field in listed.output.split('\0').filter(|field| !field.is_empty()) {
            let Some((_, relative)) = field.split_once('\n') else { continue };
            if relative.trim().is_empty() {
                continue;
            }
            let path = trim_separator(&full_path(worktree.join(relative)));
            let inside = {
                let (path, prefix) = (text(&path), &prefix);
                path.len() >= prefix.len()
                    && path.is_char_boundary(prefix.len())
                    && same_text(&path[..prefix.len()], prefix)
            };
            let dot_git = path.join(".git");
            if !inside || !(dot_git.is_file() || dot_git.is_dir()) {
                continue;
            }
            cancel.check()?;
            let top =
                self.run_cancellable(&path, &["rev-parse", "--is-inside-work-tree", "--show-prefix"], Some(cancel))?;
            if top.exit_code != 0 || lines(&top.output) != ["true"] {
                continue;
            }
            found.push(path.clone());
            found.extend(self.populated_submodules(&path, cancel, depth + 1)?);
        }
        Ok(found)
    }
}

/// "git version 2.46.2.windows.1" (or "2.39.5 (Apple Git-154)") and the "feature: fsmonitor--daemon" line.
/// C#: `ParseGitBuild`.
pub fn parse_git_build(output: &str) -> (GitVersion, bool) {
    const MARKER: &str = "git version ";
    let digits = |text: &str| -> (Option<u32>, usize) {
        let length = text.bytes().take_while(u8::is_ascii_digit).count();
        (text[..length].parse().ok(), length)
    };
    let mut version = (0, 0, 0);
    let mut from = 0;
    while let Some(found) = output[from..].find(MARKER) {
        let start = from + found + MARKER.len();
        let rest = &output[start..];
        let (major, length) = digits(rest);
        if let Some(major) = major
            && let Some(after) = rest[length..].strip_prefix('.')
        {
            let (minor, length) = digits(after);
            if let Some(minor) = minor {
                let patch = after[length..].strip_prefix('.').map(|tail| digits(tail).0).unwrap_or(None).unwrap_or(0);
                version = (major, minor, patch);
                break;
            }
        }
        from = start;
    }
    let daemon = lines(output).iter().any(|line| line.trim() == "feature: fsmonitor--daemon");
    (version, daemon)
}

/// Git's boolean spellings; `None` for anything else (a hook path, "keep"). C#: `ParseBoolean`.
fn parse_boolean(value: &str) -> Option<bool> {
    let text = value.trim().to_lowercase();
    match text.as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" | "" => Some(false),
        _ => text.parse::<i64>().ok().map(|number| number != 0),
    }
}

/// Network drives and shares: UNC paths, mapped network drives, and network mounts on macOS and Linux.
/// C#: `NetworkPaths.IsNetwork`.
pub(crate) fn is_network_path(path: &Path) -> bool {
    let Ok(full) = std::path::absolute(path) else { return false };
    let text = full.to_string_lossy().into_owned();
    if cfg!(windows) {
        if text.starts_with(r"\\") || text.starts_with("//") {
            return !text.starts_with(r"\\?\") || text.to_ascii_uppercase().starts_with(r"\\?\UNC\");
        }
        return windows_root(&text).is_some_and(|root| drive_is_network(&root));
    }
    network_mount_of(&full)
}

/// The drive root of a path like `C:\dir` ("C:\").
fn windows_root(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':').then(|| format!("{}:\\", &text[..1]))
}

/// `GetDriveType` is `DRIVE_REMOTE` (4).
#[cfg(windows)]
fn drive_is_network(root: &str) -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: a NUL-terminated wide string that outlives the call.
    unsafe { GetDriveTypeW(wide.as_ptr()) == 4 }
}

#[cfg(not(windows))]
fn drive_is_network(_root: &str) -> bool {
    false
}

/// The mount that holds the path: the longest mount point it lies under, a network file system or not.
/// (C# compares the mount point as a text prefix; whole folders are compared here, so `/mnt/share2` is not inside
/// `/mnt/share`.)
#[cfg(not(windows))]
fn network_mount_of(full: &Path) -> bool {
    let table = if cfg!(target_os = "macos") {
        std::process::Command::new("/sbin/mount")
            .output()
            .ok()
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        std::fs::read_to_string("/proc/mounts").ok()
    };
    table.is_some_and(|table| {
        let mounts = if cfg!(target_os = "macos") { parse_mount_output(&table) } else { parse_proc_mounts(&table) };
        mount_is_network(&mounts, full)
    })
}

#[cfg(windows)]
fn network_mount_of(_full: &Path) -> bool {
    false
}

/// The file system types `DriveInfo` reports as network drives.
#[cfg(any(not(windows), test))]
const NETWORK_FILE_SYSTEMS: [&str; 14] = [
    "cifs",
    "smb",
    "smb2",
    "smb3",
    "smbfs",
    "nfs",
    "nfs4",
    "ncpfs",
    "afs",
    "afpfs",
    "coda",
    "ftpfs",
    "sshfs",
    "fuse.sshfs",
];

/// `(mount point, file system type)` of each mount, from `/proc/mounts` ("device mountpoint type options ...", spaces
/// in the mount point written as `\040`).
#[cfg(any(not(windows), test))]
fn parse_proc_mounts(table: &str) -> Vec<(PathBuf, String)> {
    table
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let _device = fields.next()?;
            let point = fields.next()?.replace("\\040", " ");
            Some((PathBuf::from(point), fields.next()?.to_string()))
        })
        .collect()
}

/// `(mount point, file system type)` of each mount, from macOS' `mount` ("device on /point (type, option, ...)").
#[cfg(any(not(windows), test))]
fn parse_mount_output(table: &str) -> Vec<(PathBuf, String)> {
    table
        .lines()
        .filter_map(|line| {
            let (_, rest) = line.split_once(" on ")?;
            let open = rest.rfind(" (")?;
            let kind = rest[open + 2..].split([',', ')']).next()?.trim();
            Some((PathBuf::from(&rest[..open]), kind.to_string()))
        })
        .collect()
}

#[cfg(any(not(windows), test))]
fn mount_is_network(mounts: &[(PathBuf, String)], full: &Path) -> bool {
    mounts
        .iter()
        .filter(|(point, _)| full.starts_with(point))
        .max_by_key(|(point, _)| point.components().count())
        .is_some_and(|(_, kind)| NETWORK_FILE_SYSTEMS.contains(&kind.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_git_build_line_gives_the_version_and_the_daemon_feature() {
        assert_eq!(
            parse_git_build("git version 2.46.2.windows.1\ncpu: x86_64\nfeature: fsmonitor--daemon\nzlib: 1.3.1\n"),
            ((2, 46, 2), true)
        );
        assert_eq!(parse_git_build("git version 2.39.5 (Apple Git-154)\ncpu: arm64\n"), ((2, 39, 5), false));
        assert_eq!(parse_git_build("git version 2.37\r\nfeature: fsmonitor--daemon\r\n"), ((2, 37, 0), true));
        assert_eq!(parse_git_build("no version here\n"), ((0, 0, 0), false));
    }

    #[test]
    fn git_booleans_and_hook_paths_are_told_apart() {
        for yes in ["true", "Yes", " on ", "1", "2"] {
            assert_eq!(parse_boolean(yes), Some(true), "{yes}");
        }
        for no in ["false", "NO", "off", "0", "", "  "] {
            assert_eq!(parse_boolean(no), Some(false), "{no}");
        }
        assert_eq!(parse_boolean(".git/hooks/query-watchman"), None);
        assert_eq!(parse_boolean("keep"), None);
    }

    #[test]
    fn network_mounts_are_found_from_the_mount_tables() {
        let proc_table =
            "/dev/sda1 / ext4 rw 0 0\nserver:/export /mnt/share nfs4 rw 0 0\n//host/s /mnt/my\\040smb cifs rw 0 0\n";
        let mounts = parse_proc_mounts(proc_table);
        assert!(mount_is_network(&mounts, Path::new("/mnt/share/project")));
        assert!(mount_is_network(&mounts, Path::new("/mnt/my smb/x")));
        assert!(!mount_is_network(&mounts, Path::new("/mnt/share2/project")));
        assert!(!mount_is_network(&mounts, Path::new("/home/user")));
        let mac_table = "/dev/disk3s1s1 on / (apfs, sealed, local, read-only, journaled)\n//user@host/data on /Volumes/data (smbfs, nodev, nosuid, mounted by user)\n";
        let mounts = parse_mount_output(mac_table);
        assert!(mount_is_network(&mounts, Path::new("/Volumes/data/repo")));
        assert!(!mount_is_network(&mounts, Path::new("/Users/someone")));
    }
}
