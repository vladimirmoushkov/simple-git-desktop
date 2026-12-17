//! Where the selected Git reads its system and global configuration and attributes, as reported by `git var -l`
//! (Git 2.42 and later), and the small cache file that keeps the answer between runs. Port of `GitLocations.cs`
//! (`GitLocations`, `GitLocationResolver`; `GitInstallation.WindowsRoot` is `process::windows_root`).
//!
//! The in-process routes need it to read the same files as Git, on every platform and for every installation (Git for
//! Windows, distribution packages, Homebrew, Xcode tools). Until the answer is known they decline and Git's command
//! line answers. Git for Windows' layout is known without a process and confirmed in the background; elsewhere the
//! answer of an earlier run is reused from the cache file, keyed by the executable, HOME and XDG_CONFIG_HOME, and
//! confirmed in the background (`cache_path` says where the file is).
//!
//! `LibGit2Search` (aligning libgit2's search paths) stays in `native.rs`, which holds the in-process route.

use crate::GitVersion;
use crate::process::{full_path, windows_root};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

/// C#: `GitLocations`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitLocations {
    pub attributes_system: Option<PathBuf>,
    pub attributes_global: Option<PathBuf>,
    pub config_system: Option<PathBuf>,
    pub config_global: Vec<PathBuf>,
    pub git_version: Option<GitVersion>,
}

/// "git version 2.46.2.windows.1" gives (2, 46, 2). C#: `GitLocations.ParseVersion` (the regex
/// `git version (\d+)\.(\d+)(?:\.(\d+))?`, found anywhere in the text).
pub fn parse_version(text: &str) -> Option<GitVersion> {
    let mut search = text;
    while let Some(position) = search.find("git version ") {
        let rest = &search[position + "git version ".len()..];
        if let Some(version) = version_at(rest) {
            return Some(version);
        }
        search = rest;
    }
    None
}

fn version_at(text: &str) -> Option<GitVersion> {
    fn number(text: &str) -> Option<(u32, &str)> {
        let end = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
        if end == 0 { None } else { Some((text[..end].parse().ok()?, &text[end..])) }
    }
    let (major, rest) = number(text)?;
    let (minor, rest) = number(rest.strip_prefix('.')?)?;
    let patch = rest.strip_prefix('.').and_then(number).map_or(0, |(patch, _)| patch);
    Some((major, minor, patch))
}

fn normalize(path: &str) -> PathBuf {
    full_path(if cfg!(windows) { path.replace('/', "\\") } else { path.to_string() })
}

impl GitLocations {
    /// Reads the `GIT_ATTR_SYSTEM=`, `GIT_ATTR_GLOBAL=`, `GIT_CONFIG_SYSTEM=` and `GIT_CONFIG_GLOBAL=` lines of
    /// `git var -l` (and a `git version` line). None unless the system files and at least one global file are named.
    /// C#: `GitLocations.Parse`.
    pub fn parse(output: &str) -> Option<GitLocations> {
        let (mut attributes_system, mut attributes_global, mut config_system) = (None, None, None);
        let mut version = None;
        let mut global: Vec<String> = Vec::new();
        for line in output.split('\n') {
            let text = line.trim_end_matches('\r');
            let value = |entry: &str| entry[entry.find('=').map_or(0, |i| i + 1)..].to_string();
            if text.starts_with("GIT_ATTR_SYSTEM=") {
                attributes_system = Some(value(text));
            } else if text.starts_with("GIT_ATTR_GLOBAL=") {
                attributes_global = Some(value(text));
            } else if text.starts_with("GIT_CONFIG_SYSTEM=") {
                config_system = Some(value(text));
            } else if text.starts_with("GIT_CONFIG_GLOBAL=") {
                global.push(value(text));
            } else if text.starts_with("git version ") {
                version = parse_version(text);
            }
        }
        let (attributes_system, config_system) = (attributes_system?, config_system?);
        if global.is_empty() {
            return None;
        }
        Some(GitLocations {
            attributes_system: Some(normalize(&attributes_system)),
            attributes_global: attributes_global.map(|path| normalize(&path)),
            config_system: Some(normalize(&config_system)),
            config_global: global.iter().map(|path| normalize(path)).collect(),
            git_version: version,
        })
    }

    /// The lines `parse` reads (what the cache file stores).
    fn to_text(&self) -> String {
        let show = |path: &Option<PathBuf>| path.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let mut text = format!("GIT_ATTR_SYSTEM={}\n", show(&self.attributes_system));
        if self.attributes_global.is_some() {
            text.push_str(&format!("GIT_ATTR_GLOBAL={}\n", show(&self.attributes_global)));
        }
        text.push_str(&format!("GIT_CONFIG_SYSTEM={}\n", show(&self.config_system)));
        for global in &self.config_global {
            text.push_str(&format!("GIT_CONFIG_GLOBAL={}\n", global.display()));
        }
        if let Some((major, minor, patch)) = self.git_version {
            text.push_str(&format!("git version {major}.{minor}.{patch}\n"));
        }
        text
    }
}

/// The variable that moves the settings file (Workspace's `SettingsLocation.OverrideVariable`).
pub const SETTINGS_PATH_VARIABLE: &str = "SIMPLE_GIT_DESKTOP_SETTINGS_PATH";

/// The cache file's name.
pub const CACHE_FILE_NAME: &str = "git-locations-v1.json";

/// Next to the settings file when `SIMPLE_GIT_DESKTOP_SETTINGS_PATH` names one (fully qualified, as for the
/// settings), so an isolated run writes nothing under the user's application data; otherwise `SimpleGitDesktop` under
/// the local application-data folder. C#: `GitLocationResolver.CachePath`.
pub fn cache_path(variable: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(settings) = variable(SETTINGS_PATH_VARIABLE).filter(|s| !s.trim().is_empty())
        && Path::new(&settings).is_absolute()
        && let Some(folder) = Path::new(&settings).parent().filter(|f| !f.as_os_str().is_empty())
    {
        return folder.join(CACHE_FILE_NAME);
    }
    let data = local_application_data().unwrap_or_else(std::env::temp_dir);
    data.join("SimpleGitDesktop").join(CACHE_FILE_NAME)
}

/// .NET's `SpecialFolder.LocalApplicationData` (not created): `%LOCALAPPDATA%` on Windows, `$XDG_DATA_HOME` or
/// `~/.local/share` elsewhere.
fn local_application_data() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        var("LOCALAPPDATA").or_else(|| var("USERPROFILE").map(|p| p.join("AppData").join("Local")))
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|p| p.join(".local").join("share")))
    }
}

/// Runs `git <args>` in a folder and returns its output, or None when Git fails (C#: the `runGit` delegate).
pub type RunGit = dyn Fn(&Path, &[&str]) -> Option<String> + Send + Sync;

struct State {
    locations: Option<GitLocations>,
    confirmation_started: bool,
    /// The answer is known (`current` stops predicting).
    confirmed: bool,
    /// The confirmation also finished writing the cache file (what `confirmed` waits for, like C#'s task).
    finished: bool,
}

struct Shared {
    executable: PathBuf,
    environment: HashMap<String, String>,
    run_git: Box<RunGit>,
    state: Mutex<State>,
    done: Condvar,
}

/// Resolves `GitLocations` without blocking reads: until the answer is known `current` gives None (the in-process
/// routes decline) and a background resolution runs. C#: `GitLocationResolver`.
#[derive(Clone)]
pub struct GitLocationResolver {
    shared: Arc<Shared>,
}

impl GitLocationResolver {
    /// `environment` holds the variables this Git instance sets for its processes; they win over the process
    /// environment (C#: the `environment` dictionary).
    pub fn new(
        executable: PathBuf,
        environment: HashMap<String, String>,
        run_git: impl Fn(&Path, &[&str]) -> Option<String> + Send + Sync + 'static,
    ) -> GitLocationResolver {
        GitLocationResolver {
            shared: Arc::new(Shared {
                executable,
                environment,
                run_git: Box::new(run_git),
                state: Mutex::new(State {
                    locations: None,
                    confirmation_started: false,
                    confirmed: false,
                    finished: false,
                }),
                done: Condvar::new(),
            }),
        }
    }

    /// A resolver whose answer is known and final: no process, no cache file, no background thread (the built-in
    /// engine's, from its configuration context).
    pub(crate) fn fixed(locations: GitLocations) -> GitLocationResolver {
        GitLocationResolver {
            shared: Arc::new(Shared {
                executable: PathBuf::new(),
                environment: HashMap::new(),
                run_git: Box::new(|_, _| None),
                state: Mutex::new(State {
                    locations: Some(locations),
                    confirmation_started: true,
                    confirmed: true,
                    finished: true,
                }),
                done: Condvar::new(),
            }),
        }
    }

    /// The locations if known now; otherwise None and a background resolution is started.
    pub fn current(&self) -> Option<GitLocations> {
        let mut state = self.shared.state.lock().unwrap();
        if state.locations.is_none() && !state.confirmed {
            state.locations = self.shared.predicted();
        }
        if !state.confirmation_started {
            state.confirmation_started = true;
            let shared = self.shared.clone();
            std::thread::spawn(move || shared.confirm());
        }
        state.locations.clone()
    }

    /// Waits for `git var` (tests and the benchmark use this to start from a known state).
    pub fn confirmed(&self) -> Option<GitLocations> {
        let _ = self.current();
        let mut state = self.shared.state.lock().unwrap();
        while !state.finished {
            state = self.shared.done.wait(state).unwrap();
        }
        state.locations.clone()
    }
}

impl std::fmt::Debug for GitLocationResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GitLocationResolver")
    }
}

impl Shared {
    /// A variable as Git will see it: this instance's environment first, then the process environment.
    fn variable(&self, key: &str) -> Option<String> {
        self.environment.get(key).cloned().or_else(|| std::env::var(key).ok())
    }

    /// C#: `Predicted`: Git for Windows' layout without a process, else the cache of an earlier run.
    fn predicted(&self) -> Option<GitLocations> {
        if let Some(root) = windows_root(&self.executable) {
            // Git for Windows: system files under <root>\etc; global files under HOME (or USERPROFILE).
            let home = match self.variable("HOME").filter(|h| !h.is_empty()) {
                Some(home) => PathBuf::from(home),
                None => std::env::var_os("USERPROFILE").map(PathBuf::from)?,
            };
            let xdg = match self.variable("XDG_CONFIG_HOME").filter(|x| !x.is_empty()) {
                Some(xdg) => PathBuf::from(xdg),
                None => home.join(".config"),
            };
            return Some(GitLocations {
                attributes_system: Some(root.join("etc").join("gitattributes")),
                attributes_global: Some(xdg.join("git").join("attributes")),
                config_system: Some(root.join("etc").join("gitconfig")),
                config_global: vec![xdg.join("git").join("config"), home.join(".gitconfig")],
                git_version: None,
            });
        }
        self.read_cache()
    }

    /// C#: `ConfirmAsync`.
    fn confirm(&self) {
        // Whatever happens below (a panic included), whoever waits in `confirmed` is let go.
        struct Finish<'a>(&'a Shared);
        impl Drop for Finish<'_> {
            fn drop(&mut self) {
                self.0.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).finished = true;
                self.0.done.notify_all();
            }
        }
        let _finish = Finish(self);
        let temporary = std::env::temp_dir();
        let confirmed = (|| {
            let output = (self.run_git)(&temporary, &["var", "-l"])?;
            let version = (self.run_git)(&temporary, &["version"]);
            GitLocations::parse(&format!("{output}\n{}", version.unwrap_or_default().trim()))
        })();
        {
            let mut state = self.state.lock().unwrap();
            state.locations = confirmed.clone();
            state.confirmed = true;
        }
        if let Some(confirmed) = confirmed {
            self.write_cache(&confirmed);
        }
    }

    fn cache_key(&self) -> String {
        let metadata = std::fs::metadata(&self.executable).ok();
        let length = metadata.as_ref().map_or(-1, |m| m.len() as i64);
        let time = metadata
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| (d.as_nanos() / 100) as i64);
        let variable = |key: &str| self.variable(key).unwrap_or_default();
        [
            self.executable.to_string_lossy().into_owned(),
            length.to_string(),
            time.to_string(),
            variable("HOME"),
            variable("XDG_CONFIG_HOME"),
            variable("PREFIX"),
        ]
        .join("\n")
    }

    fn cache_path(&self) -> PathBuf {
        cache_path(&|key| self.variable(key))
    }

    fn read_cache(&self) -> Option<GitLocations> {
        let text = std::fs::read_to_string(self.cache_path()).ok()?;
        let document: serde_json::Value = serde_json::from_str(&text).ok()?;
        GitLocations::parse(document.as_object()?.get(&self.cache_key())?.as_str().unwrap_or(""))
    }

    fn write_cache(&self, locations: &GitLocations) {
        // The cache only saves one process start at the next launch.
        let _ = (|| -> std::io::Result<()> {
            let path = self.cache_path();
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder)?;
            }
            let mut entries = serde_json::Map::new();
            if let Ok(text) = std::fs::read_to_string(&path)
                && let Ok(serde_json::Value::Object(existing)) = serde_json::from_str(&text)
            {
                for (key, value) in existing.into_iter().take(16) {
                    entries.insert(key, serde_json::Value::String(value.as_str().unwrap_or("").to_string()));
                }
            }
            entries.insert(self.cache_key(), serde_json::Value::String(locations.to_text()));
            let temporary = PathBuf::from(format!("{}.{}.tmp", path.display(), std::process::id()));
            std::fs::write(&temporary, serde_json::Value::Object(entries).to_string())?;
            std::fs::rename(&temporary, &path)
        })();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A panic in the confirmation (here: in the function that runs Git) must not leave `confirmed` waiting for ever.
    #[test]
    fn a_panic_in_the_confirmation_lets_the_waiter_go() {
        let resolver = GitLocationResolver::new(PathBuf::from("no-such-git"), HashMap::new(), |_, _| {
            panic!("a test makes the confirmation fail")
        });
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(resolver.confirmed());
        });
        receiver.recv_timeout(std::time::Duration::from_secs(20)).expect("the waiter must be let go");
    }
}
