//! Test harness for sgd_core's integration tests. Port of `tests/SimpleGit.Core.Tests/Sandbox.cs`
//! (`TestEnvironment` and `Sandbox`).
//!
//! Each file in `tests/` is its own test binary; use this module with `mod common;` and start every test with
//! `common::git()` or `Sandbox::new(..)`, which set up the environment first.
#![allow(dead_code)]

use sgd_core::Git;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Environment {
    root: PathBuf,
    git: PathBuf,
}

/// C#: `TestEnvironment.Initialize` (a module initializer). HOME, USERPROFILE and XDG_CONFIG_HOME point into a private
/// temporary folder before Git or libgit2 is first used, and the runner's `GIT_CONFIG_*` variables are dropped, so the
/// user's global configuration never takes part. The system configuration is off for every Git process the helpers start
/// and for every engine made with [`native`] (a test about the system file names its own, see there).
///
/// This is the only place a test may change the process environment (docs/RUST.md, "Tests"). It runs once, before
/// any test of the binary starts Git: every test enters through `git()` or `Sandbox::new`, which wait for it.
fn environment() -> &'static Environment {
    static ENVIRONMENT: OnceLock<Environment> = OnceLock::new();
    ENVIRONMENT.get_or_init(|| {
        // Links resolved (macOS: `/var` is a link to `/private/var`, and Git reports the latter) and, on Windows, the
        // long name of every part: a temporary folder named with 8.3 short names (`C:\Users\NAME~1\...`) is not the
        // path Git and libgit2 report. `canonicalize` adds the `\\?\` prefix there, which is dropped again.
        let temp = std::env::temp_dir();
        let temp = std::fs::canonicalize(&temp).unwrap_or(temp);
        let temp = match temp.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
            Some(plain) if !plain.starts_with("UNC\\") => PathBuf::from(plain),
            _ => temp,
        };
        remove_stale_roots(&temp);
        let root = temp.join(format!("simplegit-core-tests-{}", std::process::id()));
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".config").join("git")).expect("create the test home");
        std::fs::write(
            home.join(".gitconfig"),
            "[user]\n\tname = Core Tests\n\temail = core-tests@example.invalid\n[init]\n\tdefaultBranch = main\n\
             [advice]\n\tdetachedHead = false\n[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n",
        )
        .expect("write the test .gitconfig");
        // SAFETY: runs once, before any test of this binary reads the environment or starts Git (see above).
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
            std::env::set_var("GIT_TERMINAL_PROMPT", "0");
            // The user's folder is the test home for everything that asks (Windows: USERPROFILE too), and no variable of
            // the runner names another configuration. The system file is switched off per Git process (`run_process`) and
            // per engine (`native`), not here: an engine reads the process's variables after its own, and a command-route
            // `Git` declines when `GIT_CONFIG_NOSYSTEM` is set at all. A safe run does set it for the whole process
            // (AGENTS.md), so it is dropped here with the other runner variables, and every Git the helpers start
            // is given its own.
            std::env::set_var("USERPROFILE", &home);
            for name in [
                "HOMEDRIVE",
                "HOMEPATH",
                "GIT_CONFIG_GLOBAL",
                "GIT_CONFIG_NOSYSTEM",
                "GIT_CONFIG_SYSTEM",
                "GIT_CONFIG_PARAMETERS",
                "GIT_CONFIG_COUNT",
            ] {
                std::env::remove_var(name);
            }
        }
        let git = match std::env::var_os("SIMPLE_GIT_DESKTOP_TEST_GIT").filter(|v| !v.is_empty()) {
            Some(chosen) => PathBuf::from(chosen),
            None => Git::find()
                .expect("Git is required for these tests.")
                .executable()
                .expect("a command Git")
                .to_path_buf(),
        };
        Environment { root, git }
    })
}

/// Test runs that ended without cleaning up (a crash, a debugger stop) leave their root; remove the ones older than
/// a day, so concurrent runs are never touched.
fn remove_stale_roots(temp: &Path) {
    let Ok(entries) = std::fs::read_dir(temp) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("simplegit-core-tests-") {
            continue;
        }
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if old.is_some_and(|age| age.as_secs() > 24 * 3600) {
            try_delete(&entry.path());
        }
    }
}

/// The Git executable the tests use (`SIMPLE_GIT_DESKTOP_TEST_GIT`, or the one `Git::find` finds).
pub fn git_executable() -> PathBuf {
    environment().git.clone()
}

/// The test's Git as a command for a test that has to start it by hand (a pipe, an input, a failing exit it checks
/// itself): the same private configuration as [`run`] gives every Git it starts (no system file, no `GIT_CONFIG_GLOBAL`
/// of the person who runs the tests), `LC_ALL=C`, no optional locks. Never `Command::new(git_executable())`: that reads
/// the machine's system configuration (Git for Windows: `core.autocrlf=true`, the hooks of Git LFS).
///
/// The folder rule of [`run`] holds here as far as a command can hold it before its folder is known: it starts in the
/// tests' temporary root (never in the checkout the tests run from, whose repository a Git with no folder of its own
/// would otherwise use). A test that sets another `current_dir` names a folder inside the temporary folder;
/// [`command_in`] checks that, and keeps Git's search from climbing above it (`GIT_CEILING_DIRECTORIES`). `command`
/// itself leaves the environment alone beyond the configuration: a test that compares what a hook sees needs it equal.
pub fn command() -> Command {
    let mut command = Command::new(&environment().git);
    command
        .current_dir(&environment().root)
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_NOSYSTEM", if SYSTEM_CONFIG.load(Ordering::Relaxed) { "0" } else { "1" })
        .env_remove("GIT_CONFIG_GLOBAL");
    command
}

/// [`command`] for `args` in `directory`, refused before Git is started unless `directory` is absolute and inside the
/// temporary folder (the same check as [`run`]'s).
pub fn command_in(directory: &Path, args: &[&str]) -> Command {
    let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
    assert!(
        guard_allows(directory, args, &temp),
        "refusing to run Git outside the temporary folder: {}",
        directory.display()
    );
    let mut command = command();
    command.current_dir(directory).args(args);
    if let Some(above) = temp.parent() {
        command.env("GIT_CEILING_DIRECTORIES", above);
    }
    command
}

/// Puts the environment in place (the private HOME and XDG_CONFIG_HOME) without starting anything. The crate's own unit
/// tests call it where the built-in engine reads the process environment, so a test that runs first does not read the
/// owner's home and claim libgit2's process-wide search paths for it.
pub fn prepare() {
    let _ = environment();
}

/// A Core instance for the test's Git (C#: `TestEnvironment.CoreAsync`). Each call gives a new instance with its own
/// caches and helpers, like `new GitRepository(..)`.
pub fn git() -> Git {
    let git = Git::with_executable(environment().git.clone());
    // Where this Git reads its configuration is known before the first read, so the in-process routes are allowed at
    // once on every system (C#: `ConfirmLocationsAsync`).
    git.locations().confirmed();
    git
}

static SYSTEM_CONFIG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// From now on the helpers' Git reads the installed system configuration, as the command route does. For a test that
/// compares the command route's own Git with what the helpers prepare or read (its clone, its untracked cache): both
/// must see one configuration. A switch of this test binary, never an environment variable.
pub fn keep_system_config() {
    SYSTEM_CONFIG.store(true, Ordering::Relaxed);
}

/// An engine with the test's private configuration: the process's variables are the test home's (`HOME`, `USERPROFILE`,
/// `XDG_CONFIG_HOME`, no `GIT_CONFIG_GLOBAL`), and the system file is off (`GIT_CONFIG_NOSYSTEM=1`), as for every Git the
/// helpers start. A test that names a system file or a fake install root (`GIT_CONFIG_SYSTEM`, `GIT_CONFIG_NOSYSTEM`,
/// `ProgramFiles`, `LOCALAPPDATA`) keeps what it names. Never `Git::native` in a test about anything else.
pub fn native(variables: impl IntoIterator<Item = (String, String)>) -> Git {
    environment();
    let mut variables: Vec<(String, String)> = variables.into_iter().collect();
    let names_a_system_file = variables.iter().any(|(name, _)| {
        ["GIT_CONFIG_SYSTEM", "GIT_CONFIG_NOSYSTEM", "ProgramFiles", "LOCALAPPDATA"]
            .iter()
            .any(|known| name.eq_ignore_ascii_case(known))
    });
    if !names_a_system_file {
        variables.push(("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()));
    }
    Git::native(variables)
}

/// A temporary folder for one test, deleted when dropped (C#: `Sandbox`).
pub struct Sandbox {
    pub root: PathBuf,
}

impl Sandbox {
    /// `name` is the test's name (C# takes it from `[CallerMemberName]`); a counter keeps folders apart.
    pub fn new(name: &str) -> Sandbox {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let root = environment().root.join(format!("{name}-{}", COUNTER.fetch_add(1, Ordering::Relaxed) + 1));
        std::fs::create_dir_all(&root).expect("create the sandbox");
        Sandbox { root }
    }

    pub fn path(&self, parts: &[&str]) -> PathBuf {
        parts.iter().fold(self.root.clone(), |path, part| path.join(part))
    }

    /// Creates a repository with deterministic settings and returns its checkout path (`autocrlf` false).
    pub fn init(&self, name: &str) -> PathBuf {
        self.init_with(name, false)
    }

    pub fn init_with(&self, name: &str, autocrlf: bool) -> PathBuf {
        let path = self.path(&[name]);
        std::fs::create_dir_all(&path).expect("create the repository folder");
        run(&path, &["init", "--quiet", "--initial-branch=main"]);
        run(&path, &["config", "core.autocrlf", if autocrlf { "true" } else { "false" }]);
        run(&path, &["config", "core.safecrlf", "false"]);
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

    /// `git add -A` and a commit (empty allowed); returns the new commit's id.
    pub fn commit(&self, directory: &Path, message: &str) -> String {
        run(directory, &["add", "-A"]);
        run(directory, &["commit", "--quiet", "--allow-empty", "-m", message]);
        run(directory, &["rev-parse", "HEAD"]).trim().to_string()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        try_delete(&self.root);
    }
}

/// Runs the test's Git in `directory` and returns its output; panics with Git's error when it fails.
pub fn run(directory: &Path, args: &[&str]) -> String {
    run_process(directory, None, &[], args)
}

/// As `run`, with variables (such as a fixed `GIT_COMMITTER_DATE`) for this one Git process. Never set them on the
/// test process: tests run in parallel, and every Git process another test starts would inherit them.
pub fn run_with(environment: &[(&str, &str)], directory: &Path, args: &[&str]) -> String {
    run_process(directory, None, environment, args)
}

pub fn run_input(directory: &Path, input: &str, args: &[&str]) -> String {
    run_process(directory, Some(input), &[], args)
}

/// The commands a test may run on a scale fixture: they only read.
const READ_ONLY_COMMANDS: [&str; 10] = [
    "log",
    "rev-parse",
    "rev-list",
    "diff-tree",
    "show",
    "cat-file",
    "ls-tree",
    "ls-files",
    "show-ref",
    "for-each-ref",
];

/// Folders that tests added with `allow_scale_fixture_for_the_guard_test` (the guard's own test makes a small fixture).
static EXTRA_FIXTURES: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Registers a folder as a scale fixture root. Only the test of this guard needs it: the real fixtures are named by
/// `SIMPLE_GIT_DESKTOP_SCALE_FIXTURES` or are `artifacts/fixtures` of the checkout.
pub fn allow_scale_fixture_for_the_guard_test(root: &Path) {
    EXTRA_FIXTURES.lock().unwrap().push(root.to_path_buf());
}

fn plain(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").trim_start_matches("//?/").to_ascii_lowercase()
}

/// Whether the helpers may run Git with `args` in `directory`: inside `temp` (the temporary folder), or, for a command
/// that reads, on exactly a scale fixture root. Everything else is refused before Git is started.
pub fn guard_allows(directory: &Path, args: &[&str], temp: &Path) -> bool {
    let inside =
        std::fs::canonicalize(directory).is_ok_and(|real| plain(&real).starts_with(&format!("{}/", plain(temp))));
    let reads = args.first().is_some_and(|name| READ_ONLY_COMMANDS.contains(name));
    directory.is_absolute() && (inside || (reads && is_scale_fixture(directory)))
}

/// Whether `directory` is exactly `<fixtures>/medium/repo` or `<fixtures>/large/repo`.
fn is_scale_fixture(directory: &Path) -> bool {
    let Ok(real) = std::fs::canonicalize(directory) else { return false };
    let base = std::env::var_os("SIMPLE_GIT_DESKTOP_SCALE_FIXTURES")
        .filter(|root| !root.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../artifacts/fixtures"));
    let mut roots: Vec<PathBuf> = ["medium", "large"].iter().map(|tier| base.join(tier).join("repo")).collect();
    roots.extend(EXTRA_FIXTURES.lock().unwrap().iter().cloned());
    roots.iter().filter_map(|root| std::fs::canonicalize(root).ok()).any(|root| plain(&root) == plain(&real))
}

fn run_process(directory: &Path, input: Option<&str>, variables: &[(&str, &str)], args: &[&str]) -> String {
    use std::io::Write;
    // Lane rules, "Git commands in scripts": the folder is named, absolute and inside the test's temporary folder, and
    // `GIT_CEILING_DIRECTORIES` keeps Git from finding a repository above it (a folder that is not there would otherwise
    // run Git in whatever repository the current folder lies in).
    let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
    assert!(
        guard_allows(directory, args, &temp),
        "refusing to run Git outside the temporary folder: {}",
        directory.display()
    );
    let mut command = Command::new(&environment().git);
    command
        .arg("-C")
        .arg(directory)
        .current_dir(directory)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        // no system file (Git for Windows' `etc\gitconfig` brings `filter.lfs`, `core.autocrlf=true` and the hooks of Git LFS):
        // the same private configuration as the engines of [`native`]; a test may name a system file in `variables`
        .env("GIT_CONFIG_NOSYSTEM", if SYSTEM_CONFIG.load(Ordering::Relaxed) { "0" } else { "1" })
        // the test's own global configuration is `HOME/.gitconfig`; a variable of the person who runs the tests must not
        // point Git at another file (and hide the one the tests write)
        .env_remove("GIT_CONFIG_GLOBAL");
    if let Some(above) = temp.parent() {
        command.env("GIT_CEILING_DIRECTORIES", above);
    }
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

/// Deletes a folder, clearing read-only attributes first (Git's object files are read-only on Windows); retries
/// while another process (an antivirus scan, a helper that is closing) holds a file.
pub fn try_delete(path: &Path) {
    for _ in 0..5 {
        if !path.exists() {
            return;
        }
        clear_read_only(path);
        if std::fs::remove_dir_all(path).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

fn clear_read_only(path: &Path) {
    let Ok(entries) = std::fs::read_dir(path) else { return };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            clear_read_only(&entry.path());
        } else if let Ok(metadata) = entry.metadata() {
            let mut permissions = metadata.permissions();
            if permissions.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = std::fs::set_permissions(entry.path(), permissions);
            }
        }
    }
}
