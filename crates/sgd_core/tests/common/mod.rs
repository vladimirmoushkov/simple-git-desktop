//! Test harness for sgd_core's integration tests. Port of `tests/SimpleGit.Core.Tests/Sandbox.cs`
//! (`TestEnvironment` and `Sandbox`).
//!
//! Each file in `tests/` is its own test binary; use this module with `mod common;` and start every test with
//! `common::git()` or `Sandbox::new(..)`, which set up the environment first.
#![allow(dead_code)]

pub mod as_installed;
pub mod cache_tree;
pub mod every_step;
#[cfg(windows)]
pub mod marked;
pub mod no_ssh;
pub mod oracle;
pub mod search_words;
pub mod test_git;

use sgd_core::Git;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// An address prefix the test home's global configuration rewrites (`url.<base>.insteadOf`) to the binary's test root:
/// `sgd-test-mirror://<sandbox folder>/remote.git` is the `remote.git` of that sandbox.
pub const MIRROR: &str = "sgd-test-mirror://";

/// Does this when it goes, so also when the test fails. A program that waits for a sign of the test gets it then: a scope
/// waits for its threads, and they for that program. (The program itself has a limit too: a test can be killed.)
pub struct AtTheEnd<F: FnMut()>(pub F);

impl<F: FnMut()> Drop for AtTheEnd<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

struct Environment {
    root: PathBuf,
    git: PathBuf,
    /// What [`begin_with`] added to the global configuration.
    added: &'static str,
}

static ADDED: OnceLock<&'static str> = OnceLock::new();

/// Adds `settings` to the global configuration of the whole program, before its file is written for the first and only time.
/// Every test of the program has to call this before anything else here: one that comes too late fails, on every system.
pub fn begin_with(settings: &'static str) {
    let _ = ADDED.set(settings);
    assert_eq!(environment().added, settings, "a test of this program began without these settings");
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
        // The global file is read by every test's Git and engine at once, so nothing writes it after this point (on
        // Windows a reader meets "Permission denied" while `git config --global` replaces it): what a test needs there
        // is here, such as the address rewrite of `MIRROR`.
        let added = ADDED.get().copied().unwrap_or_default();
        let mirror_base = format!("{}/", root.to_string_lossy().replace('\\', "/"));
        std::fs::write(
            home.join(".gitconfig"),
            format!(
                "[user]\n\tname = Core Tests\n\temail = core-tests@example.invalid\n[init]\n\tdefaultBranch = main\n\
                 [advice]\n\tdetachedHead = false\n[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n\
                 [url \"{mirror_base}\"]\n\tinsteadOf = {MIRROR}\n{added}"
            ),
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
            no_ssh::guard(&root);
        }
        let git = test_git::test_git().expect(test_git::MISSING);
        Environment { root, git, added }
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

/// The Git executable the tests use (`SIMPLE_GIT_DESKTOP_TEST_GIT`, or the first in `PATH`).
pub fn git_executable() -> PathBuf {
    environment().git.clone()
}

/// The test's Git as a word of an `sh` script (a hook), by its full path. Never `git` by name: a hook the engine runs
/// finds that on `PATH`, where CI's tripwire job puts a stand-in that fails.
pub fn git_in_sh() -> String {
    format!("'{}'", git_executable().to_string_lossy().replace('\\', "/").replace('\'', "'\\''"))
}

/// The test's Git as a command for a test that has to start it by hand (a pipe, an input, a failing exit it checks
/// itself): the same private configuration as [`run`] gives every Git it starts (no system file, no `GIT_CONFIG_GLOBAL`
/// of the person who runs the tests), `LC_ALL=C`, no optional locks. Never `Command::new(git_executable())`: that reads
/// the machine's system configuration (Git for Windows: `core.autocrlf=true`, the hooks of Git LFS).
///
/// It starts in the tests' temporary root (never in the checkout the tests run from, whose repository a Git with no
/// folder of its own would otherwise use). A test that sets another `current_dir` names a folder inside the temporary
/// folder, as [`run`] requires. `command` leaves the environment alone beyond the configuration: a test that compares
/// what a hook sees needs it equal.
pub fn command() -> Command {
    command_of(&environment().git)
}

/// A copy of a checkout's index that is older than every file there. A Git that gets [`OldIndex::variables`] answers by what the
/// files hold, never by the clock.
///
/// A file whose times and size are those in the index is unchanged for Git, but one that is as new as the index is read. The two
/// answers differ where what Git makes of the content is not what the entry names: a Git LFS file (this Git has no filter
/// `lfs`), a content with line ends that the attributes don't allow. There the end of a second between the file and the index
/// makes another answer. (And Git leaves the index as it was.)
pub struct OldIndex(PathBuf);

impl OldIndex {
    pub fn of(checkout: &Path) -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let copy = environment().root.join(format!("old-index-{}", COUNT.fetch_add(1, Ordering::Relaxed)));
        let mut git = command();
        git.current_dir(checkout).args(["rev-parse", "--path-format=absolute", "--git-path", "index"]);
        let place = git.output().map(|output| String::from_utf8_lossy(&output.stdout).trim_end().to_string());
        // (without an index there is none for Git either)
        if let Ok(bytes) = place.and_then(std::fs::read) {
            std::fs::write(&copy, bytes).unwrap();
            let file = std::fs::File::options().write(true).open(&copy).unwrap();
            file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1)).unwrap();
        }
        Self(copy)
    }

    pub fn variables(&self) -> [(String, String); 2] {
        let copy = self.0.to_str().expect("a folder of the tests").to_string();
        [("GIT_INDEX_FILE".to_string(), copy), ("GIT_OPTIONAL_LOCKS".to_string(), "0".to_string())]
    }
}

impl Drop for OldIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// As [`command`], with the Git 2.98.0 that the variable `SGD_GIT_NEWER` names, for what that version does otherwise. None
/// without the variable.
pub fn newer_command() -> Option<Command> {
    std::env::var_os("SGD_GIT_NEWER").map(|program| command_of(Path::new(&program)))
}

fn command_of(program: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(&environment().root)
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_CONFIG_GLOBAL");
    command
}

/// Runs this test program once more with every new repository in the SHA-256 format (`GIT_DEFAULT_HASH`), without the tests
/// of `skip` (parts of their names): writes that are refused with such names. The test that calls it is called
/// `with_sha256_names`.
pub fn again_with_sha256_names(skip: &[&str]) {
    these_with_sha256_names(&[], skip);
}

/// As [`again_with_sha256_names`], only the tests with one of `names` in their name (all without any).
pub fn these_with_sha256_names(names: &[&str], skip: &[&str]) {
    let mut program = Command::new(std::env::current_exe().expect("this program"));
    program.env("GIT_DEFAULT_HASH", "sha256").args(names);
    for name in ["with_sha256_names"].iter().chain(skip) {
        program.args(["--skip", name]);
    }
    let output = program.output().expect("start this program again");
    let said = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
    assert!(output.status.success(), "{said}");
    assert!(said.contains("test result: ok.") && !said.contains(" ok. 0 passed"), "nothing ran:\n{said}");
}

/// Says so past the capture of the test runner, which shows nothing of a test that passes.
#[allow(dead_code)]
pub fn not_run(what: &str) {
    use std::io::Write as _;
    let _ = writeln!(std::io::stderr(), "NOT RUN {what}");
}

/// Runs this test program once more in a folder where names that differ only in capitals are one, as on the disks of Windows and
/// macOS (`one_name.c`), without the tests of `skip`. On those systems the program is on such a disk already. The test that
/// calls it is called `where_capitals_do_not_count`.
#[allow(dead_code)]
pub fn again_where_capitals_do_not_count(skip: &[&str]) {
    again_on_one_name_disks(&[false], &[], skip);
}

/// The same on both kinds of such a disk: a file that is renamed over one in other capitals leaves that one's name (macOS), or gets
/// the new one (Windows).
#[allow(dead_code)]
pub fn again_on_both_disks_that_ignore_capitals(skip: &[&str]) {
    again_on_one_name_disks(&[false, true], &[], skip);
}

/// As [`again_on_both_disks_that_ignore_capitals`], only the tests with one of `names` in their name.
#[allow(dead_code)]
pub fn these_on_both_disks_that_ignore_capitals(names: &[&str]) {
    again_on_one_name_disks(&[false, true], names, &[]);
}

/// Runs only the test `name` of this program on both kinds, and `body` when that is where it runs already.
#[allow(dead_code)]
pub fn on_both_disks_that_ignore_capitals(name: &str, body: impl FnOnce()) {
    if std::env::var_os("SGD_ONE_NAME").is_some() || !cfg!(target_os = "linux") {
        return body();
    }
    again_on_one_name_disks(&[false, true], &["--exact", name], &[]);
}

fn again_on_one_name_disks(kinds: &[bool], arguments: &[&str], skip: &[&str]) {
    if !cfg!(target_os = "linux") || std::env::var_os("SGD_ONE_NAME").is_some() {
        return;
    }
    let folder = std::env::temp_dir().join(format!("sgd-one-name-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("a folder");
    let folder = std::fs::canonicalize(folder).expect("the folder");
    let library = folder.join("one_name.so");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/common/one_name.c");
    let built =
        Command::new("cc").args(["-shared", "-fPIC", "-w", "-o"]).arg(&library).arg(source).arg("-ldl").output();
    match built {
        Err(error) => {
            not_run(&format!("where capitals do not count: there is no C compiler `cc` ({error})"));
            return;
        }
        Ok(built) => assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr)),
    }
    for new_name_wins in kinds {
        let place = folder.join(if *new_name_wins { "new" } else { "old" });
        std::fs::create_dir_all(&place).expect("a folder");
        let mut program = Command::new(std::env::current_exe().expect("this program"));
        program.env("LD_PRELOAD", &library).env("SGD_ONE_NAME", &place).env("TMPDIR", &place).arg("--nocapture");
        if *new_name_wins {
            program.env("SGD_NEW_NAME_WINS", "1");
        }
        program.args(arguments);
        for name in ["with_sha256_names", "where_capitals_do_not_count"].iter().chain(skip) {
            program.args(["--skip", name]);
        }
        let output = program.output().expect("start this program again");
        let said = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
        assert!(output.status.success(), "{said}");
        assert!(said.contains("test result: ok.") && !said.contains(" ok. 0 passed"), "nothing ran:\n{said}");
        assert!(!said.contains("tells capitals apart"), "the rig was not at work:\n{said}");
    }
    let _ = std::fs::remove_dir_all(&folder);
}

/// How many digits the ids of this program's new repositories have (see [`again_with_sha256_names`]).
pub fn id_digits() -> usize {
    if std::env::var_os("GIT_DEFAULT_HASH").is_some_and(|name| name == "sha256") { 64 } else { 40 }
}

/// The id written as `text`, of either format.
pub fn oid(text: &str) -> git2::Oid {
    let format = if text.trim().len() == 64 { git2::ObjectFormat::Sha256 } else { git2::ObjectFormat::Sha1 };
    git2::Oid::from_str_ext(text.trim(), format).expect("an object id")
}

/// Puts the environment in place (the private HOME and XDG_CONFIG_HOME) without starting anything. The crate's own unit
/// tests call it where the built-in engine reads the process environment, so a test that runs first does not read the
/// owner's home and claim libgit2's process-wide search paths for it.
pub fn prepare() {
    let _ = environment();
}

/// The version of the test's Git, as (major, minor).
pub fn git_version() -> (u32, u32) {
    let output = std::process::Command::new(git_executable()).arg("--version").output().expect("run git --version");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut parts = text.trim().trim_start_matches("git version ").split('.').map(|part| part.parse::<u32>().ok());
    (parts.next().flatten().unwrap_or(0), parts.next().flatten().unwrap_or(0))
}

/// The one difference in the order of hook calls that is known (and on the owner's list): Git 2.56 announces `preparing`
/// for HEAD and `prepared` after the files and the index were written (after `post-index-change 1 0`); this engine
/// announces them before the first file, so that a hook that refuses leaves everything as it was. The two calls (the
/// `preparing` whose line ends in ` HEAD` and the `prepared` right after it) are put where Git has them; nothing else
/// moves, and nothing is sorted. `stop_at` ends the search for the index change (a later event that is not part of this
/// move, such as `post-merge`).
pub fn in_git_order(mut events: Vec<String>, stop_at: &str) -> Vec<String> {
    let mut at = 0;
    while at + 1 < events.len() {
        let opens = events[at].starts_with("reference-transaction preparing")
            && events[at].ends_with(" HEAD")
            && events[at + 1].starts_with("reference-transaction prepared");
        let later = events[at + 2..]
            .iter()
            .take_while(|event| stop_at.is_empty() || !event.starts_with(stop_at))
            .position(|event| event.starts_with("post-index-change"));
        match (opens, later) {
            (true, Some(offset)) => {
                let first = events.remove(at);
                let second = events.remove(at);
                // right after the index change, which moved up by two
                events.insert(at + offset + 1, first);
                events.insert(at + offset + 2, second);
                at += offset + 3;
            }
            _ => at += 1,
        }
    }
    events
}

/// A twin that holds only for the newest Git (CI's: 2.56): a test Git that is older fails with the way to get the right
/// one. It never skips silently.
pub fn require_git_at_least(major: u32, minor: u32) {
    let (found_major, found_minor) = git_version();
    assert!(
        (found_major, found_minor) >= (major, minor),
        "this twin needs Git {major}.{minor} or newer as its oracle (CI's Git), but the test Git is \
         {found_major}.{found_minor} ({}): set SIMPLE_GIT_DESKTOP_TEST_GIT to the full path of a newer git.exe \
         (and put its folder first in PATH, because some tests start a bare `git`)",
        git_executable().display()
    );
}

/// An engine with the test's private configuration: the process's variables are the test home's (`HOME`, `USERPROFILE`,
/// `XDG_CONFIG_HOME`, no `GIT_CONFIG_GLOBAL`), and the system file is off (`GIT_CONFIG_NOSYSTEM=1`), as for every Git the
/// helpers start. A test that names a system file or a fake install root (`GIT_CONFIG_SYSTEM`, `GIT_CONFIG_NOSYSTEM`,
/// `ProgramFiles`, `LOCALAPPDATA`) keeps what it names. Never `Git::native` in a test about anything else.
pub fn native(variables: impl IntoIterator<Item = (String, String)>) -> Git {
    environment();
    let mut variables: Vec<(String, String)> = variables.into_iter().collect();
    // (an install root is where Git for Windows is looked for: elsewhere it names nothing, and the engine would read
    // the machine's /etc/gitconfig)
    let known: &[&str] = if cfg!(windows) {
        &["GIT_CONFIG_SYSTEM", "GIT_CONFIG_NOSYSTEM", "ProgramFiles", "LOCALAPPDATA"]
    } else {
        &["GIT_CONFIG_SYSTEM", "GIT_CONFIG_NOSYSTEM"]
    };
    let names_a_system_file =
        variables.iter().any(|(name, _)| known.iter().any(|known| name.eq_ignore_ascii_case(known)));
    if !names_a_system_file {
        variables.push(("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()));
    }
    Git::native(variables)
}

/// Writes a hook, executable where files have modes. Git (and the engine) pass over a hook that is not executable, so a
/// test that only writes the file proves nothing outside Windows.
///
/// Where files have modes another program writes it. A program that a test beside this one starts at that moment would have
/// the file open for writing too, until it begins, and Linux runs no file that is open so ("Text file busy").
pub fn write_hook(path: impl AsRef<Path>, text: impl AsRef<[u8]>) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        let mut shell = std::process::Command::new("/bin/sh");
        shell.args(["-c", "cat > \"$0\""]).arg(path.as_ref()).stdin(std::process::Stdio::piped());
        let mut shell = shell.spawn()?;
        let sent = shell.stdin.take().expect("it is piped").write_all(text.as_ref());
        if !shell.wait()?.success() {
            return Err(std::io::Error::other(format!("{} was not written", path.as_ref().display())));
        }
        sent?;
    }
    #[cfg(not(unix))]
    std::fs::write(&path, text)?;
    make_executable(path.as_ref())
}

/// Gives a file the executable bit where files have modes.
pub fn make_executable(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    let _ = path;
    Ok(())
}

/// A temporary folder for one test, deleted when dropped (C#: `Sandbox`).
pub struct Sandbox {
    pub root: PathBuf,
}

impl Sandbox {
    /// `name` is the test's name (C# takes it from `[CallerMemberName]`); a counter keeps folders apart. Of a long
    /// name only the beginning is used: with SHA-256 names, a file that a push writes below it had a path of 263
    /// characters on Windows, where Git takes 259.
    pub fn new(name: &str) -> Sandbox {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let name: String = name.chars().take(40).collect();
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
        no_ssh::check();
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

/// Where Git runs and which command it runs, for `args` started in `directory`: the options that come before the command
/// are `-c <name=value>`, `-C <path>` (it moves the folder, as Git does: an absolute path replaces it) and
/// `--no-optional-locks`. Any other option before the command, or no command, gives no name (and is refused).
fn effective<'a>(directory: &Path, args: &[&'a str]) -> (PathBuf, Option<&'a str>) {
    let mut folder = directory.to_path_buf();
    let mut rest = args.iter().copied();
    while let Some(arg) = rest.next() {
        match arg {
            "-c" => {
                rest.next();
            }
            "-C" => match rest.next() {
                Some(path) => folder = folder.join(path),
                None => return (folder, None),
            },
            "--no-optional-locks" => {}
            other if other.starts_with('-') => return (folder, None),
            command => return (folder, Some(command)),
        }
    }
    (folder, None)
}

/// Whether the helpers may run Git with `args` in `directory`: inside `temp` (the temporary folder), or, for a command
/// that reads, on exactly a scale fixture root. Everything else is refused before Git is started. Leading options of Git
/// (`-c k=v`, `-C path`, `--no-optional-locks`) are looked through: the command after them decides whether it reads, and
/// `-C` moves the folder that is checked.
pub fn guard_allows(directory: &Path, args: &[&str], temp: &Path) -> bool {
    let (folder, command) = effective(directory, args);
    let inside =
        std::fs::canonicalize(&folder).is_ok_and(|real| plain(&real).starts_with(&format!("{}/", plain(temp))));
    let reads = command.is_some_and(|name| READ_ONLY_COMMANDS.contains(&name));
    directory.is_absolute() && (inside || (reads && is_scale_fixture(&folder)))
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
        .env("GIT_CONFIG_NOSYSTEM", "1")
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
            "git {} failed in {} ({:?}): {}",
            args.join(" "),
            directory.display(),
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
