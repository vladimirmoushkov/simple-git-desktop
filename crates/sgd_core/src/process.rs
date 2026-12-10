//! The Git process runner. Port of `GitProcess.cs`: the same environment, `-c` options and error text.

use anyhow::Result;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// An error from Git (C#: `GitException`).
#[derive(Debug, Clone)]
pub struct GitError {
    pub message: String,
    pub exit_code: i32,
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GitError {}

pub(crate) fn git_error(message: impl Into<String>, exit_code: i32) -> anyhow::Error {
    anyhow::Error::new(GitError { message: message.into(), exit_code })
}

/// C#: `GitResult`.
#[derive(Debug)]
pub(crate) struct GitResult {
    pub exit_code: i32,
    pub output: String,
    pub error: String,
}

impl GitResult {
    /// C#: `EnsureSuccess(params int[] alsoAccepted)`.
    pub fn ensure_success(&self, also_accepted: &[i32]) -> Result<()> {
        if self.exit_code == 0 || also_accepted.contains(&self.exit_code) {
            return Ok(());
        }
        let mut message = self.error.trim().to_string();
        if message.is_empty() {
            message = self.output.trim().to_string();
        }
        Err(git_error(
            if message.is_empty() { format!("Git exited with code {}.", self.exit_code) } else { safe_error(&message) },
            self.exit_code,
        ))
    }
}

/// Removes the user info from URLs in an error message (C#: `GitProcess.SafeError`, `(?i)(https?://)[^\s/@]+@`).
pub(crate) fn safe_error(message: &str) -> String {
    let lower = message.to_ascii_lowercase();
    let mut result = String::with_capacity(message.len());
    let mut position = 0;
    while position < message.len() {
        let rest = &lower[position..];
        let scheme = if rest.starts_with("https://") {
            Some(8)
        } else if rest.starts_with("http://") {
            Some(7)
        } else {
            None
        };
        if let Some(length) = scheme {
            let after = position + length;
            let tail = &message[after..];
            let user_end = tail.find(|c: char| c.is_whitespace() || c == '/' || c == '@').unwrap_or(tail.len());
            result.push_str(&message[position..after]);
            if user_end > 0 && tail[user_end..].starts_with('@') {
                position = after + user_end + 1;
            } else {
                position = after;
            }
            continue;
        }
        let ch = message[position..].chars().next().unwrap();
        result.push(ch);
        position += ch.len_utf8();
    }
    result
}

/// Options of one Git command (the C# `RunAsync` parameters that reads use).
#[derive(Default, Clone)]
pub(crate) struct RunOptions {
    pub literal_paths: bool,
    pub output_limit: Option<usize>,
    /// A long-lived helper: standard input is a pipe and diagnostics are dropped (C#: `StartHelper`).
    pub helper: bool,
    /// Standard input for the command (C#: `standardInput`, UTF-8 text there). Written, then closed.
    pub input: Option<Vec<u8>>,
    /// A write: Git may take optional locks (C#: `readOnly: false`; reads set `GIT_OPTIONAL_LOCKS=0`).
    pub write: bool,
    /// Variables for this one command, over the process environment (C#: `commandEnvironment`).
    pub environment: Vec<(String, String)>,
    /// Git's index for this command (C#: `indexFile`, `GIT_INDEX_FILE`).
    pub index_file: Option<PathBuf>,
}

/// The real Git binary behind Git for Windows' `cmd\git.exe` wrapper and its Unix tools directory.
#[derive(Debug, Clone)]
pub(crate) struct LocalClient {
    pub executable: PathBuf,
    pub unix_bin: PathBuf,
}

#[derive(Debug)]
pub(crate) struct GitProcess {
    pub executable: PathBuf,
    local: OnceLock<Option<LocalClient>>,
}

const MINGW_DIRECTORIES: [&str; 4] = ["ucrt64", "mingw64", "clangarm64", "mingw32"];
const OUTPUT_LIMIT: usize = 32 * 1024 * 1024;
const ERROR_LIMIT: usize = 16 * 1024;

impl GitProcess {
    pub fn new(executable: PathBuf) -> Self {
        GitProcess { executable, local: OnceLock::new() }
    }

    /// C#: `FindLocalReadClient`.
    pub fn local_client(&self) -> Option<&LocalClient> {
        self.local.get_or_init(|| find_local_client(&self.executable)).as_ref()
    }

    /// Runs Git read-only in `directory` and collects the output. C#: `RunAsync`.
    pub fn run(&self, directory: &Path, args: &[&str], options: &RunOptions) -> Result<GitResult> {
        let owned: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
        self.run_owned(directory, &owned, options)
    }

    pub fn run_owned(&self, directory: &Path, args: &[String], options: &RunOptions) -> Result<GitResult> {
        let mut child = self.start(directory, args, options)?;
        let writer = options.input.clone().and_then(|input| {
            child.stdin.take().map(|mut stdin| {
                std::thread::spawn(move || {
                    use std::io::Write;
                    // Git may exit before it reads everything (an error): that is not a failure of the write.
                    let _ = stdin.write_all(&input);
                })
            })
        });
        let mut stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let limit = options.output_limit.unwrap_or(OUTPUT_LIMIT);
        let error_reader = std::thread::spawn(move || read_limited(&mut stderr, ERROR_LIMIT));
        let (out, truncated) = read_limited(&mut stdout, limit);
        let (err, _) = error_reader.join().unwrap_or_default();
        let status = child.wait()?;
        if let Some(writer) = writer {
            let _ = writer.join();
        }
        let exit_code = status.code().unwrap_or(-1);
        if truncated {
            return Err(git_error("Git returned more data than this view can display.", exit_code));
        }
        Ok(GitResult {
            exit_code,
            output: String::from_utf8_lossy(&out).into_owned(),
            error: String::from_utf8_lossy(&err).into_owned(),
        })
    }

    /// Starts a long-lived read-only helper (binary standard streams; never takes optional locks).
    pub fn start_helper(&self, directory: &Path, args: &[String]) -> Result<std::process::Child> {
        self.start(directory, args, &RunOptions { helper: true, ..Default::default() })
    }

    fn start(&self, directory: &Path, args: &[String], options: &RunOptions) -> Result<std::process::Child> {
        // Local commands start the real binary with the wrapper's environment (see GitProcess.Start).
        let local = if uses_local_client(args) { self.local_client() } else { None };
        let mut command = Command::new(local.map(|l| &l.executable).unwrap_or(&self.executable));
        command.current_dir(directory);
        command
            .stdin(if options.helper || options.input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(if options.helper { Stdio::null() } else { Stdio::piped() });
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        command.args(["--no-pager", "-c", "color.ui=false", "-c", "core.quotepath=false"]);
        if options.literal_paths {
            command.arg("--literal-pathspecs");
        }
        command.args(args);

        for (key, value) in &options.environment {
            command.env(key, value);
        }
        if let Some(client) = local {
            apply_wrapper_environment(&mut command, client);
        }
        for variable in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_NAMESPACE",
            "GIT_PREFIX",
        ] {
            command.env_remove(variable);
        }
        if let Some(index_file) = &options.index_file {
            command.env("GIT_INDEX_FILE", index_file);
        }
        command.env("LC_ALL", "C");
        command.env("GIT_TERMINAL_PROMPT", "0");
        if !options.write {
            command.env("GIT_OPTIONAL_LOCKS", "0");
        }
        command.env("GCM_INTERACTIVE", "0");
        for (key, _) in std::env::vars_os() {
            let upper = key.to_string_lossy().to_ascii_uppercase();
            if upper.starts_with("GIT_TRACE") || upper.starts_with("GCM_TRACE") || upper == "GIT_CURL_VERBOSE" {
                command.env_remove(&key);
            }
        }
        command.spawn().map_err(|e| git_error(format!("Unable to start Git in {}. {}", directory.display(), e), -1))
    }
}

fn read_limited(reader: &mut impl Read, limit: usize) -> (Vec<u8>, bool) {
    let mut data = Vec::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut truncated = false;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let take = read.min(limit.saturating_sub(data.len()));
                data.extend_from_slice(&buffer[..take]);
                truncated |= take != read;
            }
        }
    }
    (data, truncated)
}

/// C#: `UsesLocalClient`: everything but the network commands, credential helpers and the version check.
fn uses_local_client(args: &[String]) -> bool {
    let mut index = 0;
    while index < args.len() {
        if args[index] == "-c" {
            index += 2;
            continue;
        }
        return !matches!(
            args[index].as_str(),
            "--version"
                | "credential-manager"
                | "fetch"
                | "pull"
                | "push"
                | "clone"
                | "ls-remote"
                | "remote-https"
                | "submodule"
        );
    }
    false
}

/// What Git for Windows' git-wrapper sets before starting the real binary: MSYSTEM, MSYS=disable_pcon and PATH
/// starting with `<mingw>\bin`, `usr\bin` and `%HOME%\bin` (C#: `ApplyWrapperEnvironment`).
fn apply_wrapper_environment(command: &mut Command, client: &LocalClient) {
    let bin = client.executable.parent().unwrap_or(Path::new(""));
    let system = bin.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_ascii_uppercase());
    if std::env::var_os("MSYSTEM").is_none()
        && let Some(system) = system
    {
        command.env("MSYSTEM", system);
    }
    if std::env::var_os("MSYS").is_none() {
        command.env("MSYS", "disable_pcon");
    }
    let mut home = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from);
    if home.is_none() {
        let drive = std::env::var("HOMEDRIVE").unwrap_or_default();
        let path = std::env::var("HOMEPATH").unwrap_or_default();
        let combined = format!("{drive}{path}");
        home = if !drive.is_empty() && !path.is_empty() && Path::new(&combined).is_dir() {
            Some(PathBuf::from(combined))
        } else {
            std::env::var_os("USERPROFILE").map(PathBuf::from)
        };
    }
    let mut parts: Vec<PathBuf> = vec![bin.to_path_buf(), client.unix_bin.clone()];
    if let Some(home) = home {
        parts.push(home.join("bin"));
    }
    if let Some(path) = std::env::var_os("PATH") {
        parts.extend(std::env::split_paths(&path));
    }
    if let Ok(joined) = std::env::join_paths(parts) {
        command.env("PATH", joined);
    }
}

fn find_local_client(path: &Path) -> Option<LocalClient> {
    if !cfg!(windows) {
        return None;
    }
    let commands = path.parent()?;
    let is_git_exe = path.file_name()?.to_string_lossy().eq_ignore_ascii_case("git.exe");
    let is_cmd = commands.file_name()?.to_string_lossy().eq_ignore_ascii_case("cmd");
    let root = commands.parent()?;
    if !is_git_exe || !is_cmd || !root.join("git-bash.exe").exists() {
        return None;
    }
    let unix_bin = root.join("usr").join("bin");
    MINGW_DIRECTORIES
        .iter()
        .map(|target| root.join(target).join("bin").join("git.exe"))
        .find(|p| p.exists())
        .map(|executable| LocalClient { executable, unix_bin })
}

/// Git for Windows' installation root for any of its three executables (C#: `GitInstallation.WindowsRoot`).
pub(crate) fn windows_root(executable: &Path) -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let directory = executable.parent()?;
    let name = directory.file_name()?.to_string_lossy().to_string();
    let lower = name.to_ascii_lowercase();
    let mut root = if lower == "cmd" || lower == "bin" { directory.parent().map(Path::to_path_buf) } else { None };
    if let (Some(r), true) = (&root, lower == "bin")
        && let Some(mingw) = r.file_name()
        && MINGW_DIRECTORIES.iter().any(|m| mingw.to_string_lossy().eq_ignore_ascii_case(m))
    {
        root = r.parent().map(Path::to_path_buf);
    }
    root.filter(|r| r.join("git-bash.exe").exists() && r.join("etc").is_dir())
}

/// C#: `Path.GetFullPath` (lexical: separators and `..` normalised, no symbolic links resolved).
pub(crate) fn full_path(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = absolute.to_string_lossy();
    if cfg!(windows) {
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
        PathBuf::from(text.replace('/', "\\"))
    } else {
        absolute
    }
}

/// Executable candidates in the order of `GitProcess.ExistingExecutables`.
pub(crate) fn existing_executables() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut candidates: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        for dir in std::env::split_paths(&path) {
            let text = dir.to_string_lossy().trim().trim_matches('"').to_string();
            let dir = PathBuf::from(text);
            if dir.is_absolute() {
                candidates.push(dir.join("git.exe"));
            }
        }
        let mut homes: Vec<OsString> = Vec::new();
        for variable in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(home) = std::env::var_os(variable) {
                homes.push(home);
            }
        }
        for home in homes {
            candidates.push(PathBuf::from(home).join("Git").join("cmd").join("git.exe"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            candidates.push(PathBuf::from(local).join("Programs").join("Git").join("cmd").join("git.exe"));
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            candidates.push(
                PathBuf::from(profile)
                    .join("scoop")
                    .join("apps")
                    .join("git")
                    .join("current")
                    .join("cmd")
                    .join("git.exe"),
            );
        }
    } else {
        let xcode = [
            "/Library/Developer/CommandLineTools/usr/bin/git",
            "/Applications/Xcode.app/Contents/Developer/usr/bin/git",
        ];
        let mut directories: Vec<PathBuf> = std::env::split_paths(&path).filter(|d| d.is_absolute()).collect();
        for fixed in
            ["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin", "/home/linuxbrew/.linuxbrew/bin", "/opt/local/bin"]
        {
            directories.push(PathBuf::from(fixed));
        }
        for directory in directories {
            let candidate = directory.join("git");
            if cfg!(target_os = "macos") && candidate == Path::new("/usr/bin/git") {
                candidates.extend(xcode.iter().map(PathBuf::from));
            } else {
                candidates.push(candidate);
            }
        }
        if cfg!(target_os = "macos") {
            candidates.extend(xcode.iter().map(PathBuf::from));
        }
    }
    let mut seen: Vec<String> = Vec::new();
    candidates
        .into_iter()
        .filter(|p| {
            let key =
                if cfg!(windows) { p.to_string_lossy().to_ascii_lowercase() } else { p.to_string_lossy().to_string() };
            if seen.contains(&key) {
                false
            } else {
                seen.push(key);
                true
            }
        })
        .filter(|p| p.is_file())
        .collect()
}
