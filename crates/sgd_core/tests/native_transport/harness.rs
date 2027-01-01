//! Harness for the native-transport prototype (lane D). Everything here is the *test side*: it may run Git,
//! Python and OpenSSH to build fixtures and to serve disposable remotes on 127.0.0.1. The side under test is libgit2
//! through the `git2` crate and must start no process; `count_launches` proves that.
//!
//! How the launch count works (Windows): `init` puts the test process into a job object after the servers have
//! started, so every process this test binary starts later (and its descendants) is counted by the job
//! (`TotalProcesses`), while the servers and what they start are outside the job. A server that a test starts for itself
//! (`backend`, `fixture`, `proxy`) runs Git too: it is started by `launcher.py`, which is outside as well, so that the
//! count holds what the engine started and nothing else. Tests are serialised with
//! `serial()`, so a counted closure never overlaps the harness's own Git calls. On Linux the counter looks at the
//! children of this process: the living ones, and the page faults the system adds up for those that ended
//! (`count_launches`). On macOS the system tells through a `kqueue` of every `fork` and `posix_spawn` of this process
//! (`NOTE_FORK`): nothing is sampled, so one that ends at once is seen too, but several count as one. A grandchild needs
//! a child, so it cannot be missed. On other systems the counter is not implemented, and the tests that need it fail
//! instead of passing silently.
//!
//! An engine of these tests is made with `harness::git`: its saved sign-ins are an empty store, so that no test reads
//! Windows Credential Manager, the macOS Keychain or a password store of the desktop. A test that wants a sign-in sets
//! its own fake store.
//!
//! The SSH servers need paramiko. Without it they do not start, and a test that uses one fails with those words: it did
//! not run, and does not count as passed (leave it out with `--skip ssh`).
//!
//! The binary is opt-in: without `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1` every test prints a skip and returns, and
//! `init()` is never called (no server, no Python, no OpenSSL command line, no job object). The binary sets
//! process-wide environment variables in `init()` (HOME and friends, so that nothing of the owner's setup is read),
//! which AGENTS.md forbids in an ordinary test binary: that is why it has to stay a binary of its own, serialised
//! with `serial()`, and gated.
#![allow(dead_code)]

#[path = "../common/as_installed.rs"]
pub mod as_installed;
#[path = "../common/no_ssh.rs"]
pub mod no_ssh;

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// The environment variable that turns the transport tests on.
pub const GATE: &str = "SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS";

/// True when the owner or CI asked for the transport tests (they need Python 3, OpenSSH, openssl and Git). When not, the
/// test is about to return without having tested anything, and this says so in a line that `tools/ci/test-parts.py`
/// counts. It is written to the error stream itself: the test runner keeps what `println!` writes for failed tests only.
pub fn enabled() -> bool {
    let on = std::env::var(GATE).is_ok_and(|v| v == "1");
    if !on {
        use std::io::Write;
        // the file's name is the program's, with cargo's hash after the last `-`
        let file = std::env::current_exe().ok().and_then(|path| Some(path.file_stem()?.to_str()?.to_string()));
        let program = file.as_deref().and_then(|name| name.rsplit_once('-')).map_or("?", |(name, _)| name);
        let test = std::thread::current();
        let line = format!("NOT RUN: {program}::{} (network tests are off)\n", test.name().unwrap_or("?"));
        // one write, so that lines of tests that run side by side are not mixed
        let _ = std::io::stderr().write_all(line.as_bytes());
    }
    on
}

pub const USER: &str = "alice";
pub const PASSWORD: &str = "s3cret-for-tests";

pub struct Init {
    pub root: PathBuf,
    pub git: PathBuf,
    /// The Git that serves the fixtures' smart HTTP (`git http-backend`): the oracle, unless that install has none (a
    /// MinGit has no `git-http-backend`), then the full Git of the machine, or `SIMPLE_GIT_DESKTOP_TEST_SERVER_GIT`.
    pub server_git: PathBuf,
    pub ssh_keygen: PathBuf,
    pub ssh: Option<PathBuf>,
    pub python: String,
    pub servers: Servers,
    launcher: Mutex<Launcher>,
    #[cfg(windows)]
    job: isize,
}

pub struct Servers {
    pub http: Server,
    pub http_auth: Server,
    pub https_auth: Server,
    /// Redirects `/moved/<path>` to `/<path>` with a relative `Location`, and `/away/<path>` to its own absolute
    /// `http://127.0.0.1:<port>/<path>`.
    pub http_redirect: Server,
    pub ssh_ed25519: SshServer,
    /// Serves the same repositories as `ssh_ed25519`, with another host key.
    pub ssh_other: SshServer,
    /// A logging HTTP proxy; `git.example.test` is forwarded to 127.0.0.1 (no DNS lookup).
    pub proxy: Server,
    pub keys: Keys,
    /// The test CA of the HTTPS server (DER), and the one no server uses.
    pub ca_der: PathBuf,
    pub other_ca_der: PathBuf,
}

pub struct Keys {
    pub ed25519: PathBuf,
    /// Protected by `PASSPHRASE`.
    pub encrypted: PathBuf,
    /// Authorized by no server.
    pub stranger: PathBuf,
}

pub const PASSPHRASE: &str = "pass-for-tests";

impl Servers {
    /// The public half (`ssh-ed25519 AAAA...`) of a server's host key.
    pub fn host_public_key(&self, other: bool) -> String {
        let name = if other { "host-other.pub" } else { "host-ed25519.pub" };
        fs::read_to_string(init().root.join(name)).unwrap().trim().to_string()
    }
}

/// An SSH server, or none on a machine without paramiko: whoever uses it then fails.
pub struct SshServer(Option<Server>);

impl std::ops::Deref for SshServer {
    type Target = Server;

    fn deref(&self) -> &Server {
        self.0.as_ref().expect("NOT RUN: the test SSH server needs Python's paramiko, which is not installed")
    }
}

/// The process that starts the servers of single tests (`launcher.py`).
struct Launcher {
    child: Child,
    answers: BufReader<std::process::ChildStdout>,
}

impl Launcher {
    fn new(python: &str) -> Launcher {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("native_transport").join("launcher.py");
        let mut command = Command::new(python);
        command.arg("-I").arg(script).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        let mut child = quiet(&mut command).spawn().expect("start the launcher");
        let answers = BufReader::new(child.stdout.take().unwrap());
        Launcher { child, answers }
    }

    fn ask(&mut self, order: serde_json::Value) -> serde_json::Value {
        use std::io::Write;
        let stdin = self.child.stdin.as_mut().unwrap();
        writeln!(stdin, "{order}").and_then(|()| stdin.flush()).expect("ask the launcher");
        let mut line = String::new();
        self.answers.read_line(&mut line).expect("the launcher answers");
        serde_json::from_str(&line).unwrap_or_else(|error| panic!("the launcher said {line:?}: {error}"))
    }
}

/// No window of its own (Windows).
fn quiet(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}

/// The words of `command`, as the launcher takes them.
fn words(command: &Command) -> Vec<String> {
    std::iter::once(command.get_program()).chain(command.get_args()).map(|word| word.to_str().unwrap().into()).collect()
}

/// A server's process: started by this one, or by the launcher.
enum Process {
    Own(Child),
    Launched(u32),
}

/// Starts a server and returns it with the first line it prints. The servers of `init` are started before there is a
/// launcher, the later ones by it.
fn launch(command: &mut Command) -> (Process, String) {
    if let Some(init) = INIT.get() {
        let mut launcher = init.launcher.lock().unwrap_or_else(|p| p.into_inner());
        let answer = launcher.ask(serde_json::json!({ "start": words(command) }));
        return (Process::Launched(answer["pid"].as_u64().unwrap() as u32), answer["line"].as_str().unwrap().into());
    }
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = quiet(command).spawn().unwrap_or_else(|e| panic!("start {command:?}: {e}"));
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    (Process::Own(child), line)
}

/// A server process of the harness. Its stdin is the lifeline: the process exits when this test binary ends.
pub struct Server {
    pub port: u16,
    pub root: PathBuf,
    pub log: PathBuf,
    process: Mutex<Process>,
}

impl Server {
    pub fn pid(&self) -> u32 {
        match &*self.process.lock().unwrap() {
            Process::Own(child) => child.id(),
            Process::Launched(pid) => *pid,
        }
    }

    /// Ends this server (by its process handle) and waits for it.
    fn stop(&self) {
        match &mut *self.process.lock().unwrap_or_else(|p| p.into_inner()) {
            Process::Own(child) => {
                let _ = child.kill();
                let _ = child.wait();
            }
            Process::Launched(pid) => {
                let mut launcher = init().launcher.lock().unwrap_or_else(|p| p.into_inner());
                launcher.ask(serde_json::json!({ "stop": *pid }));
            }
        }
    }

    /// The request headers the HTTP server logged: `METHOD PATH te=<transfer-encoding> len=<content-length> body=<bytes
    /// received or ABORTED>`.
    pub fn header_log(&self) -> Vec<String> {
        fs::read_to_string(format!("{}.headers", self.log.display()))
            .map(|text| text.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    /// What each request for a pack said the client has (the HTTP server): one line of ids a request.
    pub fn haves(&self) -> Vec<String> {
        fs::read_to_string(format!("{}.haves", self.log.display()))
            .map(|text| text.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    /// Log lines written since `since` lines.
    pub fn log_lines(&self) -> Vec<String> {
        fs::read_to_string(&self.log).map(|text| text.lines().map(str::to_string).collect()).unwrap_or_default()
    }

    /// The SSH server's protocol debug log (algorithm lists, failures); empty for other servers.
    pub fn debug_log(&self) -> String {
        fs::read_to_string(format!("{}.paramiko", self.log.display())).unwrap_or_default()
    }

    /// A new bare repository `name.git` under the server root; returns its path.
    pub fn bare(&self, name: &str) -> PathBuf {
        let path = self.root.join(format!("{name}.git"));
        // Tests share the servers: a repository of an earlier test with the same name starts over.
        remove_all(&path);
        run_git(&self.root, &["init", "--quiet", "--bare", "--initial-branch=main", path.to_str().unwrap()]);
        path
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
        give_back(&self.root);
    }
}

/// The folders that a server or a test of this run has now.
static TAKEN: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// An empty folder for one server or test alone. Rows that run beside each other may give the same name: then one would remove the
/// folder under the other, and a server whose log is gone closes its connections without an answer.
fn take_folder(kind: &str, name: &str) -> PathBuf {
    let folder = init().root.join(kind).join(name);
    let mut taken = TAKEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let is_free = !taken.contains(&folder);
    if is_free {
        taken.push(folder.clone());
    }
    drop(taken);
    assert!(is_free, "two at once want the folder {kind}/{name}: each needs a name of its own");
    remove_all(&folder);
    folder
}

fn give_back(folder: &Path) {
    TAKEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|taken| taken != folder);
}

/// A proxy of its own (`proxy_server.py` with `--auth basic:USER:PASSWORD` or `--auth negotiate`), which ends with the
/// returned value or with this test binary. (Each gets a number, so rows may give the same name.)
pub fn proxy(name: &str, extra: &[&str]) -> Server {
    static NUMBER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let number = NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let init = init();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("native_transport").join("proxy_server.py");
    let root = take_folder("proxies", &format!("{name}-{number}"));
    start_proxy_with(&init.python, &script, &root, extra)
}

/// Starts a one-purpose server of `fixture_server.py` (`--mode negotiate|basic|redirect|silent|certswap|hang`), which
/// ends with the returned value or with this test binary.
pub fn fixture(name: &str, args: &[&str]) -> Server {
    let init = init();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("native_transport").join("fixture_server.py");
    let root = take_folder("fixtures", name);
    start(&init.python, &script, &root, args)
}

/// A smart-HTTP server of `http_backend_server.py` with extra arguments (for example `--rewrite-hex`), serving its own
/// repositories under a folder of this run named `name`.
pub fn backend(name: &str, extra: &[&str]) -> Server {
    let init = init();
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("native_transport").join("http_backend_server.py");
    let root = take_folder("backends", name);
    let git_text = init.server_git.to_str().unwrap().to_string();
    let mut args = vec!["--git", git_text.as_str()];
    args.extend_from_slice(extra);
    start(&init.python, &script, &root, &args)
}

/// What a server with `--take-of-push` has written down, for one that stands between two writes of a push.
#[derive(Debug, Clone, Default)]
pub struct Taking {
    log: PathBuf,
    before: usize,
}

impl Taking {
    pub fn of(server: &Server) -> Taking {
        let mut taking = Taking { log: server.log.clone(), before: 0 };
        taking.before = taking.lines("got").len();
        taking
    }

    fn lines(&self, kind: &str) -> Vec<String> {
        let text = std::fs::read_to_string(format!("{}.{kind}", self.log.display())).unwrap_or_default();
        text.lines().map(str::to_string).collect()
    }

    /// How much of the last push came, and how long its last chunks were.
    pub fn last(&self) -> Vec<usize> {
        self.lines("got").last().unwrap().split(' ').map(|number| number.parse().unwrap()).collect()
    }

    /// Gives the server a moment to take what went out. When it has all that it is to take, it ends the connection: then this
    /// waits until that is known here, and says true.
    pub fn has_ended(&self) -> bool {
        std::thread::sleep(std::time::Duration::from_millis(10));
        if self.lines("got").len() == self.before {
            return false;
        }
        let began = std::time::Instant::now();
        while self.lines("taken").last().is_some_and(|line| line == "reads") && began.elapsed().as_secs() < 60 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        true
    }
}

/// An SSH server like `ssh_ed25519` (its host key and accounts) with extra arguments (for example `--stall-at`), serving its
/// own repositories under a folder of this run named `name`.
pub fn ssh_backend(name: &str, extra: &[&str]) -> Server {
    let init = init();
    // (it stops here on a machine without paramiko)
    let _ = init.servers.ssh_ed25519.port;
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("native_transport").join("ssh_server.py");
    let root = take_folder("backends", name);
    let (git, host_key) = (init.server_git.display().to_string(), init.root.join("host-ed25519").display().to_string());
    let authorized = format!("{}.pub", init.servers.keys.ed25519.display());
    let mut args = vec!["--git", &git, "--host-key", &host_key, "--authorized", &authorized];
    args.extend_from_slice(extra);
    start(&init.python, &script, &root, &args)
}

/// A new test CA and a server certificate signed by it, in a folder of this run: (certificate, key, the certificate in
/// DER form).
pub fn certificate(folder: &str) -> (PathBuf, PathBuf, PathBuf) {
    let root = init().root.clone();
    let (cert, key) = make_certificate(&root, folder, "serverAuth");
    let der = root.join(folder).join("leaf.der");
    fs::write(&der, der_of(&cert)).unwrap();
    (cert, key, der)
}

/// A certificate for 127.0.0.1 that is made for signing in (`clientAuth`), not for a server: (certificate, key).
#[allow(dead_code)]
pub fn certificate_for_clients(folder: &str) -> (PathBuf, PathBuf) {
    make_certificate(&init().root.clone(), folder, "clientAuth")
}

/// Like [`certificate`], for these names (`DNS:other.example`) instead, and one that has expired when `is_old`.
#[allow(dead_code)]
pub fn certificate_as(folder: &str, names: &str, is_old: bool) -> (PathBuf, PathBuf, PathBuf) {
    let (_, key, der) = certificate(folder);
    let dir = init().root.join(folder);
    let extensions =
        format!("basicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\nsubjectAltName={names}\n");
    let settings = "[ca]\ndefault_ca=one\n[one]\ndatabase=index\nnew_certs_dir=.\nserial=serial\ndefault_md=sha256\npolicy=any\n\
                    [any]\ncommonName=supplied\n[of_a_server]\n";
    fs::write(dir.join("again.cnf"), format!("{settings}{extensions}")).unwrap();
    fs::write(dir.join("index"), "").unwrap();
    fs::write(dir.join("serial"), format!("{}\n", if is_old { "5101" } else { "5102" })).unwrap();
    let mut command = Command::new(find_program(&["openssl.exe", "openssl"]).unwrap());
    command.args(["ca", "-config", "again.cnf", "-batch", "-notext", "-extensions", "of_a_server"]);
    command.args(["-cert", "ca.pem", "-keyfile", "ca.key", "-in", "server.csr", "-out", "again.pem"]);
    match is_old {
        true => command.args(["-startdate", "200101000000Z", "-enddate", "210101000000Z"]),
        false => command.args(["-days", "2"]),
    };
    let made = command.current_dir(&dir).output().expect("run openssl");
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let cert = dir.join("again.pem");
    fs::write(&der, der_of(&cert)).unwrap();
    (cert, key, der)
}

/// A server's own self-signed certificate as `openssl req -x509` makes one, which is marked as an authority: (certificate,
/// key).
#[allow(dead_code)]
pub fn self_signed_certificate(folder: &str) -> (PathBuf, PathBuf) {
    let openssl = find_program(&["openssl.exe", "openssl"]).expect("openssl is needed to make a test certificate");
    let dir = init().root.join(folder);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("own.cnf"),
        "[req]\ndistinguished_name=name\nx509_extensions=own\n[name]\n[own]\nbasicConstraints=critical,CA:TRUE\n\
         subjectAltName=DNS:localhost,IP:127.0.0.1\n",
    )
    .unwrap();
    let made = Command::new(&openssl)
        .args([
            "req",
            "-config",
            "own.cnf",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "2",
            "-subj",
            "/CN=localhost",
        ])
        .args(["-keyout", "own.key", "-out", "own.pem"])
        .current_dir(&dir)
        .output()
        .expect("run openssl");
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    (dir.join("own.pem"), dir.join("own.key"))
}

/// A server's hook that Git runs: on Linux only a file that may be executed is one.
#[allow(dead_code)]
pub fn write_hook(bare: &Path, name: &str, script: &str) {
    let hook = bare.join("hooks").join(name);
    std::fs::write(&hook, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// A certificate in DER form.
pub fn der_of(cert: &Path) -> Vec<u8> {
    // (asked again for the same one by every row of a table; by content: a test may write another one to the same path)
    static KNOWN: Mutex<Vec<(Vec<u8>, Vec<u8>)>> = Mutex::new(Vec::new());
    let content = fs::read(cert).unwrap();
    let mut known = KNOWN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((_, der)) = known.iter().find(|(known, _)| *known == content) {
        return der.clone();
    }
    let openssl = find_program(&["openssl.exe", "openssl"]).expect("openssl");
    let output = Command::new(openssl)
        .args(["x509", "-outform", "der", "-in"])
        .arg(cert)
        .stderr(Stdio::null())
        .output()
        .expect("run openssl");
    assert!(output.status.success(), "openssl x509 (leaf der)");
    known.push((content, output.stdout.clone()));
    output.stdout
}

fn find_program(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        for name in names {
            let candidate = directory.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

static INIT: OnceLock<Init> = OnceLock::new();
static SERIAL: Mutex<()> = Mutex::new(());

/// Tests of this binary take turns: the launch counter and the shared servers' logs need it.
pub fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The engine under test: the built-in one with these variables, and no saved sign-ins (never the system's store).
pub fn git(variables: impl IntoIterator<Item = (String, String)>) -> sgd_core::Git {
    let git = sgd_core::Git::native(variables);
    git.set_credential_store(std::sync::Arc::new(NoStoredSignIns));
    git
}

#[derive(Debug)]
struct NoStoredSignIns;

impl sgd_core::CredentialStore for NoStoredSignIns {
    fn find(&self, _service: &str) -> Result<Option<sgd_core::StoredCredential>, String> {
        Ok(None)
    }

    fn names(&self, _: &str) -> Result<Vec<(String, String)>, String> {
        Ok(Vec::new())
    }

    fn read(&self, _: &str, _: &str) -> Result<Option<sgd_core::StoredCredential>, String> {
        Ok(None)
    }
}

/// The environment the engine under test gets: no Git for Windows installation to read a system file from (its places,
/// `%ProgramFiles%` and `%LOCALAPPDATA%`, are an empty folder), like the oracle's `GIT_CONFIG_NOSYSTEM`.
pub fn engine_variables() -> Vec<(String, String)> {
    let empty = init().root.join("empty").display().to_string();
    vec![("ProgramFiles".to_string(), empty.clone()), ("LOCALAPPDATA".to_string(), empty)]
}

pub fn init() -> &'static Init {
    INIT.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("simplegit-nt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let home = root.join("home");
        fs::create_dir_all(home.join(".config").join("git")).unwrap();
        fs::write(
            home.join(".gitconfig"),
            "[user]\n\tname = Transport Tests\n\temail = transport-tests@example.com\n[init]\n\tdefaultBranch = main\n\
             [gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n",
        )
        .unwrap();
        // SAFETY: runs once inside `get_or_init`, before any test of this binary starts libgit2 or a thread that
        // reads the environment (every test begins with `init()`).
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("USERPROFILE", &home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
            std::env::set_var("GIT_TERMINAL_PROMPT", "0");
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
            // The oracle Git and the servers' Git read only the private configuration.
            std::env::set_var("GIT_CONFIG_GLOBAL", home.join(".gitconfig"));
            // Nothing of the owner's SSH setup can be used by accident.
            std::env::remove_var("SSH_AUTH_SOCK");
            no_ssh::guard(&root);
        }
        // libssh2 (C) reads SSH_AUTH_SOCK from the C runtime's copy of the environment, which `set_var` does not change:
        // point it at a pipe that does not exist, so that no test reaches the owner's agent (the default pipe).
        #[cfg(windows)]
        set_agent_socket(&format!("\\\\.\\pipe\\sgd-no-agent-{}", std::process::id()));
        // libgit2 reads its configuration from these places only (it would otherwise look in `%PROGRAMDATA%` and
        // next to a Git it finds on the PATH).
        let empty = root.join("empty");
        fs::create_dir_all(&empty).unwrap();
        // SAFETY: before libgit2 is used by any test thread.
        unsafe {
            use git2::{ConfigLevel, opts::set_search_path};
            set_search_path(ConfigLevel::System, &empty).unwrap();
            set_search_path(ConfigLevel::Global, &home).unwrap();
            set_search_path(ConfigLevel::XDG, home.join(".config").join("git")).unwrap();
        }

        let git = std::env::var_os("SIMPLE_GIT_DESKTOP_TEST_GIT")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| find_program(&["git.exe", "git"]))
            .expect("a Git executable is needed as the test oracle");
        let ssh_keygen =
            find_program(&["ssh-keygen.exe", "ssh-keygen"]).expect("ssh-keygen is needed to make test keys");
        let ssh = no_ssh::real_ssh();
        let python = std::env::var("SGD_TEST_PYTHON")
            .unwrap_or_else(|_| if cfg!(windows) { "python".into() } else { "python3".into() });

        let keys = make_keys(&root, &ssh_keygen);
        let (cert, key) = make_certificate(&root, "tls", "serverAuth");
        // A second certificate, which no server uses: the "wrong pin" of the TLS tests.
        make_certificate(&root, "tls-other", "serverAuth");
        let ca_der = root.join("tls").join("ca.der");
        let other_ca_der = root.join("tls-other").join("ca.der");
        let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("native_transport");
        let http_script = scripts.join("http_backend_server.py");
        let ssh_script = scripts.join("ssh_server.py");
        let server_git = server_git_for(&git);
        let git_text = server_git.to_str().unwrap().to_string();
        let authorized = [format!("{}.pub", keys.ed25519.display()), format!("{}.pub", keys.encrypted.display())];

        let http = start(&python, &http_script, &root.join("http"), &["--git", &git_text]);
        let http_auth = start(
            &python,
            &http_script,
            &root.join("http-auth"),
            &["--git", &git_text, "--user", USER, "--password", PASSWORD],
        );
        let https_auth = start(
            &python,
            &http_script,
            &root.join("https-auth"),
            &[
                "--git",
                &git_text,
                "--user",
                USER,
                "--password",
                PASSWORD,
                "--tls-cert",
                cert.to_str().unwrap(),
                "--tls-key",
                key.to_str().unwrap(),
            ],
        );
        let proxy_script = scripts.join("proxy_server.py");
        let paramiko = Command::new(&python)
            .args(["-I", "-c", "import paramiko"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        let ssh_server = |name: &str, host_key_name: &str| {
            if !paramiko {
                return SshServer(None);
            }
            let host_key = root.join(host_key_name);
            keygen(&ssh_keygen, "ed25519", &host_key, "");
            let mut args = vec![
                "--git".to_string(),
                git_text.clone(),
                "--host-key".to_string(),
                host_key.to_str().unwrap().to_string(),
                "--authorized".to_string(),
            ];
            args.extend(authorized.iter().cloned());
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            SshServer(Some(start(&python, &ssh_script, &root.join(name), &args)))
        };
        let ssh_ed25519 = ssh_server("ssh-ed25519", "host-ed25519");
        let ssh_other = ssh_server("ssh-other", "host-other");
        // `Location` relative to the server (`/x.git/...`) and absolute (`http://127.0.0.1:<port>/x.git/...`).
        let http_redirect = start(
            &python,
            &http_script,
            &root.join("http-redirect"),
            &["--git", &git_text, "--redirect-from", "/moved/", "--redirect-to", "/"],
        );
        let proxy = start_proxy(&python, &proxy_script, &root.join("proxy"));

        let servers = Servers {
            http,
            http_auth,
            https_auth,
            http_redirect,
            ssh_ed25519,
            ssh_other,
            proxy,
            keys,
            ca_der,
            other_ca_der,
        };
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut launcher = Launcher::new(&python);
        #[cfg(windows)]
        let job = job::join();
        // Counter control: the job counts a start of a process. Without this a broken counter would let every
        // `launched == 0` assertion pass.
        #[cfg(windows)]
        {
            let before = job::total_processes(job);
            let status = Command::new(&git).arg("--version").stdout(Stdio::null()).status().expect("run git --version");
            assert!(status.success());
            let after = job::total_processes(job);
            assert!(after > before, "the launch counter did not see a process start ({before} -> {after})");
            // and what the launcher starts is not in it
            let answer = launcher.ask(serde_json::json!({ "run": [git.to_str().unwrap(), "--version"] }));
            assert_eq!(answer["status"], 0);
            let launched = job::total_processes(job);
            assert_eq!(launched, after, "the launch counter counts what the harness's launcher starts");
        }
        // The same control: one that ended and was waited for, and one that still runs.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let version =
                || Command::new(&git).arg("--version").stdout(Stdio::null()).spawn().expect("run git --version");
            let ((), ended) = count_launches(|| assert!(version().wait().unwrap().success()));
            let (mut child, running) = count_launches(version);
            child.wait().unwrap();
            assert!(ended > 0 && running > 0, "the launch counter did not see a process start ({ended}, {running})");
            assert_eq!(count_launches(|| ()).1, 0, "the launch counter counts without a start");
        }
        // SAFETY: `atexit` registers a plain function that runs when the test binary ends.
        unsafe extern "C" {
            fn atexit(callback: extern "C" fn()) -> i32;
        }
        extern "C" fn cleanup() {
            if let Some(init) = INIT.get() {
                for server in [
                    Some(&init.servers.http),
                    Some(&init.servers.http_auth),
                    Some(&init.servers.https_auth),
                    Some(&init.servers.http_redirect),
                    init.servers.ssh_ed25519.0.as_ref(),
                    init.servers.ssh_other.0.as_ref(),
                    Some(&init.servers.proxy),
                ]
                .into_iter()
                .flatten()
                {
                    server.stop();
                }
                // (what it started ends with it)
                let mut launcher = init.launcher.lock().unwrap_or_else(|p| p.into_inner());
                let _ = launcher.child.kill();
                let _ = launcher.child.wait();
                // Exactly this run's folder (named by its process ID), never a pattern.
                remove_all(&init.root);
            }
        }
        // SAFETY: see above.
        assert_eq!(unsafe { atexit(cleanup) }, 0);
        Init {
            root,
            git,
            server_git,
            ssh_keygen,
            ssh,
            python,
            servers,
            launcher: Mutex::new(launcher),
            #[cfg(windows)]
            job,
        }
    })
}

fn keygen(ssh_keygen: &Path, kind: &str, path: &Path, passphrase: &str) {
    let status = Command::new(ssh_keygen)
        .args(["-q", "-t", kind, "-N", passphrase])
        .arg("-f")
        .arg(path)
        .stdout(Stdio::null())
        .status()
        .expect("run ssh-keygen");
    assert!(status.success(), "ssh-keygen {kind}");
}

/// A new key pair (`name` and `name.pub`) in this run's folder of keys, without a passphrase, that no server authorizes.
pub fn make_key(name: &str) -> PathBuf {
    let init = init();
    let path = init.root.join("keys").join(name);
    let _ = fs::remove_file(&path);
    keygen(&init.ssh_keygen, "ed25519", &path, "");
    path
}

/// The fingerprint (`SHA256:...`) of the public key file `key` + `.pub`, as the SSH server logs it.
pub fn fingerprint(key: &Path) -> String {
    let mut public = key.as_os_str().to_os_string();
    public.push(".pub");
    let output = Command::new(&init().ssh_keygen).arg("-lf").arg(public).output().expect("run ssh-keygen -l");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.split_whitespace().nth(1).unwrap_or_else(|| panic!("no fingerprint in {text:?}")).to_string()
}

fn make_keys(root: &Path, ssh_keygen: &Path) -> Keys {
    let dir = root.join("keys");
    fs::create_dir_all(&dir).unwrap();
    let ed25519 = dir.join("user-ed25519");
    keygen(ssh_keygen, "ed25519", &ed25519, "");
    let encrypted = dir.join("user-encrypted");
    keygen(ssh_keygen, "ed25519", &encrypted, PASSPHRASE);
    let stranger = dir.join("user-stranger");
    keygen(ssh_keygen, "ed25519", &stranger, "");
    Keys { ed25519, encrypted, stranger }
}

/// A test CA and a server certificate for localhost signed by it (made with the OpenSSL command line of the harness).
/// `usage` is what the certificate is made for. The tests pin the CA (`ca.der`), never the server certificate: webpki (rustls) refuses a certificate that is a CA
/// as an end-entity certificate (`CaUsedAsEndEntity`), which is what `openssl req -x509` makes by default.
fn make_certificate(root: &Path, folder: &str, usage: &str) -> (PathBuf, PathBuf) {
    let openssl = find_program(&["openssl.exe", "openssl"]).expect("openssl is needed to make a test certificate");
    let dir = root.join(folder);
    fs::create_dir_all(&dir).unwrap();
    let run = |args: &[&std::ffi::OsStr], what: &str| {
        let status = Command::new(&openssl)
            .args(args)
            .current_dir(&dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run openssl");
        assert!(status.success(), "openssl {what}");
    };
    let os = |text: &'static str| std::ffi::OsStr::new(text);
    fs::write(
        dir.join("server.ext"),
        format!(
            "subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage={usage}\n"
        ),
    )
    .unwrap();
    fs::write(
        dir.join("ca.cnf"),
        "[req]\ndistinguished_name=name\nx509_extensions=ca\n[name]\n[ca]\nbasicConstraints=critical,CA:TRUE\n\
         subjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid:always\n",
    )
    .unwrap();
    run(
        &[
            os("req"),
            os("-config"),
            os("ca.cnf"),
            os("-x509"),
            os("-newkey"),
            os("rsa:2048"),
            os("-nodes"),
            os("-days"),
            os("2"),
            os("-subj"),
            os("/CN=sgd-test-ca"),
            os("-keyout"),
            os("ca.key"),
            os("-out"),
            os("ca.pem"),
        ],
        "req (CA)",
    );
    run(&[os("x509"), os("-outform"), os("der"), os("-in"), os("ca.pem"), os("-out"), os("ca.der")], "x509 (CA der)");
    run(
        &[
            os("req"),
            os("-newkey"),
            os("rsa:2048"),
            os("-nodes"),
            os("-subj"),
            os("/CN=localhost"),
            os("-keyout"),
            os("key.pem"),
            os("-out"),
            os("server.csr"),
        ],
        "req (server)",
    );
    run(
        &[
            os("x509"),
            os("-req"),
            os("-in"),
            os("server.csr"),
            os("-CA"),
            os("ca.pem"),
            os("-CAkey"),
            os("ca.key"),
            os("-CAcreateserial"),
            os("-days"),
            os("2"),
            os("-extfile"),
            os("server.ext"),
            os("-out"),
            os("cert.pem"),
        ],
        "x509 (server)",
    );
    (dir.join("cert.pem"), dir.join("key.pem"))
}

fn start(python: &str, script: &Path, root: &Path, extra: &[&str]) -> Server {
    fs::create_dir_all(root).unwrap();
    let log = root.join("requests.log");
    let mut command = Command::new(python);
    command.arg(script).args(extra).arg("--root").arg(root).arg("--log").arg(&log);
    let (process, line) = launch(&mut command);
    let port: u16 = line.strip_prefix("READY ").and_then(|rest| rest.trim().parse().ok()).unwrap_or_else(|| {
        panic!("{} did not start: {line:?} (needs Python 3 and, for SSH, paramiko)", script.display())
    });
    Server { port, root: root.to_path_buf(), log, process: Mutex::new(process) }
}

/// An HTTP server of one test's own (`http_backend_server.py` with `extra` options), serving below `root`.
pub fn start_http_with(root: &Path, extra: &[&str]) -> Server {
    let init = init();
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("native_transport").join("http_backend_server.py");
    let mut options = vec!["--git", init.server_git.to_str().unwrap()];
    options.extend_from_slice(extra);
    let python = std::env::var("SGD_TEST_PYTHON")
        .unwrap_or_else(|_| if cfg!(windows) { "python".into() } else { "python3".into() });
    start(&python, &script, root, &options)
}

/// The proxy script takes no `--root`: only `--log` and the names it maps to loopback.
fn start_proxy(python: &str, script: &Path, root: &Path) -> Server {
    start_proxy_with(python, script, root, &[])
}

/// A proxy of its own for one test (`--auth basic:USER:PASSWORD` or `--auth negotiate`), in a folder of the test's.
pub fn start_proxy_with(python: &str, script: &Path, root: &Path, extra: &[&str]) -> Server {
    fs::create_dir_all(root).unwrap();
    let log = root.join("requests.log");
    let mut command = Command::new(python);
    command.arg("-I").arg(script).arg("--log").arg(&log).args(["--map-host", "git.example.test"]).args(extra);
    let (process, line) = launch(&mut command);
    let port: u16 = line
        .strip_prefix("READY ")
        .and_then(|rest| rest.trim().parse().ok())
        .unwrap_or_else(|| panic!("the proxy did not start: {line:?}"));
    Server { port, root: root.to_path_buf(), log, process: Mutex::new(process) }
}

// ---- a test SSH agent ---------------------------------------------------------------------------------------------

/// Sets `SSH_AUTH_SOCK` where libssh2 reads it: the C runtime's environment (and the process's, for the children).
#[cfg(windows)]
pub fn set_agent_socket(value: &str) {
    unsafe extern "C" {
        fn _putenv_s(name: *const std::ffi::c_char, value: *const std::ffi::c_char) -> std::ffi::c_int;
    }
    let value = std::ffi::CString::new(value).unwrap();
    // SAFETY: both strings are NUL-terminated; the transport tests take turns.
    assert_eq!(unsafe { _putenv_s(c"SSH_AUTH_SOCK".as_ptr(), value.as_ptr()) }, 0);
    unsafe { std::env::set_var("SSH_AUTH_SOCK", value.to_str().unwrap()) };
}

/// A fake SSH agent on a named pipe of this test run (Windows). While it lives, `SSH_AUTH_SOCK` of this process names
/// its pipe, so that libssh2 (in this process) talks to it and to nothing else; dropping it removes the variable again.
#[cfg(windows)]
pub struct Agent {
    child: Mutex<Child>,
    pub log: PathBuf,
}

#[cfg(windows)]
impl Agent {
    /// What the agent was asked, one line each: `list` and `sign SHA256:<fingerprint>`.
    pub fn log_lines(&self) -> Vec<String> {
        fs::read_to_string(&self.log).map(|text| text.lines().map(str::to_string).collect()).unwrap_or_default()
    }
}

#[cfg(windows)]
impl Drop for Agent {
    fn drop(&mut self) {
        set_agent_socket(&format!("\\\\.\\pipe\\sgd-no-agent-{}", std::process::id()));
        let mut child = self.child.lock().unwrap_or_else(|p| p.into_inner());
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(windows)]
pub fn pageant_is_running() -> bool {
    use std::os::windows::ffi::OsStrExt;
    unsafe extern "system" {
        fn FindWindowW(class: *const u16, title: *const u16) -> isize;
    }
    let wide: Vec<u16> = std::ffi::OsStr::new("Pageant").encode_wide().chain([0]).collect();
    // SAFETY: both arguments are NUL-terminated and live through the call.
    unsafe { FindWindowW(wide.as_ptr(), wide.as_ptr()) != 0 }
}

/// Pageant is a Windows program. Elsewhere libssh2 asks `SSH_AUTH_SOCK` only, which `init` removes.
#[cfg(not(windows))]
pub fn pageant_is_running() -> bool {
    false
}

/// Starts a test agent holding `keys` (private key files; `passphrase` opens the ones that have one). Returns None, after
/// saying why, when it must not run: libssh2 asks Pageant before the pipe, so if a Pageant window exists the test could
/// reach the owner's agent, and if the pipe cannot be made the default pipe would be the owner's.
#[cfg(windows)]
pub fn start_agent(keys: &[&Path], passphrase: Option<&str>) -> Option<Agent> {
    start_agent_with(keys, passphrase, &[])
}

/// `start_agent` with more arguments for the agent script (`--fail-list`).
#[cfg(windows)]
pub fn start_agent_with(keys: &[&Path], passphrase: Option<&str>, more: &[&str]) -> Option<Agent> {
    if pageant_is_running() {
        println!("SKIPPED: a Pageant window exists, and libssh2 would ask it before the test agent");
        return None;
    }
    let init = init();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("native_transport").join("ssh_agent.py");
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pipe = format!("sgd-test-agent-{}-{n}", std::process::id());
    let log = init.root.join(format!("agent-{n}.log"));
    let _ = fs::remove_file(&log);
    let mut command = Command::new(&init.python);
    command.arg(&script).args(["--pipe", &pipe, "--log"]).arg(&log).arg("--key").args(keys);
    if let Some(passphrase) = passphrase {
        command.args(["--passphrase", passphrase]);
    }
    command.args(more);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn().ok()?;
    let mut line = String::new();
    BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
    if line.trim() != "READY" {
        println!("SKIPPED: the test agent could not make its pipe ({line:?})");
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    set_agent_socket(&format!("\\\\.\\pipe\\{pipe}"));
    Some(Agent { child: Mutex::new(child), log })
}

// ---- oracle Git ---------------------------------------------------------------------------------------------------

/// The oracle Git for `dir`, which must be inside the harness's own temporary folder: `git -C <dir>`, the current folder
/// is `dir` as well, and `GIT_CEILING_DIRECTORIES` keeps Git from finding a repository above the temporary folder. A
/// folder anywhere else stops the test before Git starts (lane rules, "Git commands in scripts").
pub fn oracle_command(dir: &Path) -> Command {
    let init = init();
    let inside = |path: &Path| {
        let lower = |p: &Path| p.to_string_lossy().replace('\\', "/").trim_start_matches("//?/").to_ascii_lowercase();
        let (path, root) = (
            lower(&std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())),
            lower(&std::fs::canonicalize(&init.root).unwrap_or_else(|_| init.root.clone())),
        );
        path == root || path.starts_with(&format!("{root}/"))
    };
    assert!(dir.is_absolute() && inside(dir), "refusing to run Git outside the harness folder: {}", dir.display());
    let mut command = Command::new(&init.git);
    command.arg("-C").arg(dir).current_dir(dir);
    if let Some(parent) = init.root.parent() {
        command.env("GIT_CEILING_DIRECTORIES", parent);
    }
    command
}

/// Runs the harness's Git (the oracle) and returns its output; panics on failure.
/// As [`oracle_command`], for a Git that is timed: on Windows with what the installer sets (`as_installed`).
pub fn timed_command(dir: &Path) -> Command {
    let mut command = oracle_command(dir);
    command.envs(as_installed::variables().iter().cloned());
    command
}

pub fn run_git(dir: &Path, args: &[&str]) -> String {
    let output = oracle_command(dir).args(args).output().expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed ({}) in {}: stderr {:?} stdout {:?}",
        output.status,
        dir.display(),
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Like `run_git` but returns the exit status and the combined output.
pub fn try_git(dir: &Path, args: &[&str]) -> (bool, String) {
    let output = oracle_command(dir).args(args).output().expect("run git");
    let mut text = String::from_utf8_lossy(&output.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    (output.status.success(), text.trim().to_string())
}

/// A scratch folder of one test, removed afterwards.
pub struct Scratch {
    pub dir: PathBuf,
}

impl Scratch {
    pub fn new(name: &str) -> Scratch {
        let dir = take_folder("work", name);
        fs::create_dir_all(&dir).unwrap();
        Scratch { dir }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// A working repository with one commit on `main` (file `a.txt`).
    pub fn work(&self, name: &str) -> PathBuf {
        let dir = self.path(name);
        fs::create_dir_all(&dir).unwrap();
        run_git(&dir, &["init", "--quiet", "--initial-branch=main"]);
        commit(&dir, "a.txt", "a\n", "one");
        dir
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        remove_all(&self.dir);
        give_back(&self.dir);
        no_ssh::check();
    }
}

/// Removes a folder, clearing the read-only flags Git sets on object files on Windows.
pub fn remove_all(path: &Path) {
    for _ in 0..5 {
        if fs::remove_dir_all(path).is_ok() || !path.exists() {
            return;
        }
        clear_read_only(path);
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn clear_read_only(path: &Path) {
    let Ok(entries) = fs::read_dir(path) else { return };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            clear_read_only(&entry.path());
        } else if let Ok(metadata) = entry.metadata() {
            let mut permissions = metadata.permissions();
            if permissions.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = fs::set_permissions(entry.path(), permissions);
            }
        }
    }
}

/// Copies a folder. A repository that many rows of a table begin with is made once and copied: on Windows each start of Git
/// costs more than such a copy.
pub fn copy_all(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().map(Result::unwrap) {
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().unwrap().is_dir() {
            copy_all(&from, &to);
        } else {
            fs::copy(&from, &to).unwrap();
        }
    }
}

/// The folder `name` that `make` fills the first time it is asked for in this run. Only to be copied from.
pub fn made_once(name: &str, make: impl FnOnce(&Path)) -> PathBuf {
    static MADE: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let folder = init().root.join("made-once").join(name);
    let mut made = MADE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if !made.iter().any(|known| known == name) {
        remove_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        make(&folder);
        made.push(name.to_string());
    }
    folder
}

/// Runs `row` for every one of `rows`, a few at a time. For rows that share nothing (each with a server and folders of its
/// own); the test still has its turn (`serial`), so nothing else runs beside them. Every row is run, also when one fails, and the
/// test fails with the first failure; each has printed its own.
pub fn side_by_side<T: Sync>(rows: &[T], row: impl Fn(&T) + Sync) {
    const AT_ONCE: usize = 4;
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failed = Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..AT_ONCE.min(rows.len()) {
            scope.spawn(|| {
                while let Some(one) = rows.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| row(one)));
                    if let Err(why) = ended {
                        failed.lock().unwrap().get_or_insert(why);
                    }
                }
            });
        }
    });
    if let Some(why) = failed.into_inner().unwrap() {
        std::panic::resume_unwind(why);
    }
}

/// When a wait of libgit2 hears of a cancel. The answer of a fetch or a clone comes later: it removes its half pack or its folder
/// first, and that takes as long as the system's disk does.
pub mod heard {
    use std::cell::Cell;
    use std::ffi::c_int;
    use std::time::Instant;

    // `streams/socket.h`
    const STOP: c_int = 0;

    unsafe extern "C" {
        fn git_server_wait_set_callback(callback: Option<extern "C" fn(c_int, c_int) -> c_int>);
    }

    thread_local! {
        static HEARD: Cell<Option<Instant>> = const { Cell::new(None) };
    }

    /// Between libgit2 and the engine, which gives the answers.
    extern "C" fn between(what: c_int, value: c_int) -> c_int {
        let answer = sgd_core::server_wait_answer_for_tests(what, value);
        if what == STOP && answer != 0 && HEARD.get().is_none() {
            HEARD.set(Some(Instant::now()));
        }
        answer
    }

    /// Listens to the waits of every thread from now on. To be called when an operation waits, just before its cancel: the
    /// program's first connection sets the engine's own function.
    pub fn listen() {
        static LISTENS: std::sync::Once = std::sync::Once::new();
        // SAFETY: a plain function that lives as long as the process, and gives the engine's answers
        LISTENS.call_once(|| unsafe { git_server_wait_set_callback(Some(between)) });
    }

    /// When a wait of this thread was first told to stop, since the last time this was asked.
    pub fn take() -> Option<Instant> {
        HEARD.take()
    }
}

/// Writes `file`, commits it and returns the new commit ID.
pub fn commit(dir: &Path, file: &str, content: &str, message: &str) -> String {
    fs::write(dir.join(file), content).unwrap();
    run_git(dir, &["add", "--", file]);
    run_git(dir, &["commit", "--quiet", "-m", message]);
    run_git(dir, &["rev-parse", "HEAD"])
}

/// A commit holding `files` files of pseudo-random bytes, so a transfer takes several progress reports. The bytes depend
/// on the prefix and the message (a hash of both), so two calls with different arguments never produce the same blobs.
pub fn commit_bulk(dir: &Path, prefix: &str, files: usize, bytes: usize, message: &str) -> String {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for byte in prefix.bytes().chain([0]).chain(message.bytes()) {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3);
    }
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15 ^ hash ^ ((files as u64) << 17);
    for index in 0..files {
        let mut data = Vec::with_capacity(bytes);
        for _ in 0..bytes {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            data.push((state >> 24) as u8);
        }
        fs::write(dir.join(format!("{prefix}-{index}.bin")), data).unwrap();
    }
    run_git(dir, &["add", "--", "."]);
    run_git(dir, &["commit", "--quiet", "-m", message]);
    run_git(dir, &["rev-parse", "HEAD"])
}

// ---- launch counter ------------------------------------------------------------------------------------------------

/// Runs `body` and returns how many processes were started meanwhile. Fails the test where the counter is missing.
#[cfg(windows)]
pub fn count_launches<T>(body: impl FnOnce() -> T) -> (T, u32) {
    let job = init().job;
    let (before, named) = (job::total_processes(job), job::names().len());
    let value = body();
    let started = job::total_processes(job) - before;
    if started > 0 {
        // (shown when the test fails)
        println!("started meanwhile: {}", job::names_after(named, started as usize).join(", "));
    }
    (value, started)
}

/// Runs `body` and writes the programs that were started meanwhile to the error stream, also when the test passes.
#[cfg(windows)]
pub fn name_launches<T>(what: &str, body: impl FnOnce() -> T) -> T {
    use std::io::Write;
    let job = init().job;
    let (before, named) = (job::total_processes(job), job::names().len());
    let value = body();
    let started = job::total_processes(job) - before;
    let names = job::names_after(named, started as usize).join(", ");
    let _ = std::io::stderr().write_all(format!("{what} started {started}: {names}\n").as_bytes());
    value
}

/// Runs `body` and returns how many children this process got meanwhile: the ones that are there now and were not before,
/// and one more when a child ended and was waited for. The system adds the page faults of a waited-for child to this
/// process's own account (`cminflt`), and no program starts without one; how many children ended cannot be told, only that
/// it was not none.
#[cfg(target_os = "linux")]
pub fn count_launches<T>(body: impl FnOnce() -> T) -> (T, u32) {
    /// The parent and the page faults of the waited-for children of a process.
    fn stat(path: &Path) -> Option<(u32, u64)> {
        let text = fs::read_to_string(path.join("stat")).ok()?;
        // the program's name is in brackets and may hold anything: the fields count from the last bracket
        let fields: Vec<&str> = text[text.rfind(')')? + 1..].split_whitespace().collect();
        Some((fields.get(1)?.parse().ok()?, fields.get(8)?.parse().ok()?))
    }
    let look = || {
        let me = std::process::id();
        let children: std::collections::BTreeSet<u32> = fs::read_dir("/proc")
            .expect("read /proc")
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok().map(|pid: u32| (pid, entry.path())))
            .filter(|(_, path)| stat(path).is_some_and(|(parent, _)| parent == me))
            .map(|(pid, _)| pid)
            .collect();
        (children, stat(Path::new("/proc/self")).expect("read /proc/self/stat").1)
    };
    let (before, ended_before) = look();
    let value = body();
    let (after, ended_after) = look();
    (value, after.difference(&before).count() as u32 + u32::from(ended_after != ended_before))
}

/// Runs `body` and returns 1 when this process started a child meanwhile (`fork`, `vfork` or `posix_spawn`), and 0 when
/// it started none. The system reports one event for however many starts there were.
#[cfg(target_os = "macos")]
pub fn count_launches<T>(body: impl FnOnce() -> T) -> (T, u32) {
    let watch = forks::Watch::new();
    let value = body();
    (value, u32::from(watch.fired()))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn count_launches<T>(_body: impl FnOnce() -> T) -> (T, u32) {
    panic!("the launch counter is implemented for Windows, Linux and macOS only")
}

/// `sys/event.h`: a queue that watches this process for `NOTE_FORK`.
#[cfg(target_os = "macos")]
mod forks {
    use std::ffi::c_void;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    #[repr(C)]
    struct Event {
        ident: usize,
        filter: i16,
        flags: u16,
        fflags: u32,
        data: isize,
        udata: *mut c_void,
    }

    #[repr(C)]
    struct Timespec {
        seconds: isize,
        nanoseconds: isize,
    }

    const EVFILT_PROC: i16 = -5;
    const EV_ADD: u16 = 0x0001;
    const EV_CLEAR: u16 = 0x0020;
    const NOTE_FORK: u32 = 0x4000_0000;

    unsafe extern "C" {
        fn kqueue() -> i32;
        fn kevent(
            queue: i32,
            changes: *const Event,
            count: i32,
            events: *mut Event,
            space: i32,
            timeout: *const Timespec,
        ) -> i32;
    }

    pub struct Watch(OwnedFd);

    impl Watch {
        pub fn new() -> Watch {
            // SAFETY: no arguments; the descriptor is owned from here.
            let queue = unsafe { kqueue() };
            assert!(queue >= 0, "kqueue: {}", std::io::Error::last_os_error());
            // SAFETY: `queue` is an open descriptor nothing else owns.
            let queue = unsafe { OwnedFd::from_raw_fd(queue) };
            let watch = Event {
                ident: std::process::id() as usize,
                filter: EVFILT_PROC,
                flags: EV_ADD | EV_CLEAR,
                fflags: NOTE_FORK,
                data: 0,
                udata: std::ptr::null_mut(),
            };
            // SAFETY: one change is read, no event is written.
            let added = unsafe { kevent(queue.as_raw_fd(), &watch, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
            assert_eq!(added, 0, "watch this process: {}", std::io::Error::last_os_error());
            Watch(queue)
        }

        /// Whether a child was started since `new`. Does not wait.
        pub fn fired(&self) -> bool {
            let mut event = Event { ident: 0, filter: 0, flags: 0, fflags: 0, data: 0, udata: std::ptr::null_mut() };
            let now = Timespec { seconds: 0, nanoseconds: 0 };
            // SAFETY: room for one event, which `event` is.
            let got = unsafe { kevent(self.0.as_raw_fd(), std::ptr::null(), 0, &mut event, 1, &now) };
            assert!(got >= 0, "read the queue: {}", std::io::Error::last_os_error());
            got == 1 && event.fflags & NOTE_FORK != 0
        }
    }
}

#[cfg(windows)]
mod job {
    use std::ffi::c_void;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// The programs that were started in the job, in order.
    static NAMES: Mutex<Vec<String>> = Mutex::new(Vec::new());

    /// JOBOBJECT_ASSOCIATE_COMPLETION_PORT.
    #[repr(C)]
    struct Port {
        key: *mut c_void,
        port: isize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateIoCompletionPort(file: isize, port: isize, key: usize, threads: u32) -> isize;
        fn SetInformationJobObject(job: isize, class: i32, info: *const c_void, length: u32) -> i32;
        fn GetQueuedCompletionStatus(
            port: isize,
            message: *mut u32,
            key: *mut usize,
            process: *mut usize,
            wait: u32,
        ) -> i32;
        fn OpenProcess(access: u32, inherit: i32, process: u32) -> isize;
        fn QueryFullProcessImageNameW(process: isize, flags: u32, name: *mut u16, length: *mut u32) -> i32;
        fn CloseHandle(handle: isize) -> i32;
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> isize;
        fn AssignProcessToJobObject(job: isize, process: isize) -> i32;
        fn GetCurrentProcess() -> isize;
        fn QueryInformationJobObject(job: isize, class: i32, info: *mut c_void, length: u32, returned: *mut u32)
        -> i32;
    }

    /// JOBOBJECT_BASIC_ACCOUNTING_INFORMATION.
    #[repr(C)]
    #[derive(Default)]
    struct Accounting {
        total_user_time: i64,
        total_kernel_time: i64,
        this_period_user_time: i64,
        this_period_kernel_time: i64,
        total_page_fault_count: u32,
        total_processes: u32,
        active_processes: u32,
        total_terminated_processes: u32,
    }

    pub fn join() -> isize {
        // SAFETY: plain Win32 calls with valid arguments.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            assert!(job != 0, "CreateJobObjectW failed");
            assert!(
                AssignProcessToJobObject(job, GetCurrentProcess()) != 0,
                "AssignProcessToJobObject failed (a parent job without nesting support?)"
            );
            let port = CreateIoCompletionPort(-1, 0, 0, 1);
            assert!(port != 0, "CreateIoCompletionPort failed");
            let told = Port { key: std::ptr::null_mut(), port };
            let size = std::mem::size_of::<Port>() as u32;
            // (class 7: the job tells the port of every process that starts in it)
            assert!(
                SetInformationJobObject(job, 7, (&raw const told).cast(), size) != 0,
                "SetInformationJobObject failed"
            );
            std::thread::spawn(move || listen(port));
            job
        }
    }

    /// Takes down the name of every program the job tells of.
    fn listen(port: isize) {
        const NEW_PROCESS: u32 = 6;
        loop {
            let (mut message, mut key, mut process) = (0u32, 0usize, 0usize);
            // SAFETY: the port stays open, and the three places are valid. (The last one holds a process id, no address.)
            if unsafe { GetQueuedCompletionStatus(port, &mut message, &mut key, &mut process, u32::MAX) } == 0 {
                return;
            }
            if message == NEW_PROCESS {
                NAMES.lock().unwrap().push(name_of(process as u32));
            }
        }
    }

    fn name_of(process: u32) -> String {
        const QUERY_LIMITED: u32 = 0x1000;
        let mut name = [0u16; 1024];
        let mut length = name.len() as u32;
        // SAFETY: `name` has the length that is passed, and the handle is closed here.
        let found = unsafe {
            let handle = OpenProcess(QUERY_LIMITED, 0, process);
            let found = handle != 0 && QueryFullProcessImageNameW(handle, 0, name.as_mut_ptr(), &mut length) != 0;
            if handle != 0 {
                CloseHandle(handle);
            }
            found
        };
        if found { String::from_utf16_lossy(&name[..length as usize]) } else { "one that ended too soon".to_string() }
    }

    pub fn names() -> Vec<String> {
        NAMES.lock().unwrap().clone()
    }

    /// The names after the first `known`, once there are `expected` of them (they come a moment later than the count).
    pub fn names_after(known: usize, expected: usize) -> Vec<String> {
        let until = Instant::now() + Duration::from_secs(2);
        while names().len() < known + expected && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        names().split_off(known)
    }

    pub fn total_processes(job: isize) -> u32 {
        let mut info = Accounting::default();
        let mut returned = 0u32;
        // SAFETY: `info` is a valid JOBOBJECT_BASIC_ACCOUNTING_INFORMATION (class 1) of the size passed.
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                1,
                (&mut info as *mut Accounting).cast(),
                std::mem::size_of::<Accounting>() as u32,
                &mut returned,
            )
        };
        assert!(ok != 0, "QueryInformationJobObject failed");
        info.total_processes
    }
}

/// The Git whose `http-backend` serves the fixtures: `SIMPLE_GIT_DESKTOP_TEST_SERVER_GIT`, else `oracle` when its install
/// has `git-http-backend`, else the full Git for Windows of the machine (a MinGit, which CI's newest Git can be here, has
/// no `git-http-backend`). The server only speaks the protocol; the oracle's own behaviour is what the twins compare.
fn server_git_for(oracle: &Path) -> PathBuf {
    if let Some(named) = std::env::var_os("SIMPLE_GIT_DESKTOP_TEST_SERVER_GIT").filter(|v| !v.is_empty()) {
        return PathBuf::from(named);
    }
    let has_backend = |git: &Path| {
        Command::new(git)
            .arg("--exec-path")
            .output()
            .ok()
            .map(|out| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
            .is_some_and(|dir| dir.join("git-http-backend.exe").is_file() || dir.join("git-http-backend").is_file())
    };
    if has_backend(oracle) {
        return oracle.to_path_buf();
    }
    for variable in ["ProgramFiles", "ProgramW6432"] {
        if let Some(root) = std::env::var_os(variable) {
            let candidate = PathBuf::from(root).join("Git").join("cmd").join("git.exe");
            if candidate.is_file() && has_backend(&candidate) {
                return candidate;
            }
        }
    }
    oracle.to_path_buf()
}

/// Runs this test program once more in repositories with SHA-256 names, on servers with such repositories; without the tests
/// named in `skip`.
pub fn again_with_sha256_names(skip: &[&str]) {
    these_with_sha256_names(&[], skip);
}

/// The same, only the tests with one of `names` in their name (all without any).
pub fn these_with_sha256_names(names: &[&str], skip: &[&str]) {
    let mut program = std::process::Command::new(std::env::current_exe().unwrap());
    program.env("GIT_DEFAULT_HASH", "sha256").args(names).args(["--skip", "with_sha256_names"]);
    for name in skip {
        program.args(["--skip", name]);
    }
    let output = program.output().unwrap();
    let said = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
    assert!(output.status.success(), "{said}");
    assert!(said.contains("test result: ok.") && !said.contains(" ok. 0 passed"), "nothing ran:\n{said}");
}

/// How many digits the ids of this program's new repositories have.
pub fn id_digits() -> usize {
    if std::env::var_os("GIT_DEFAULT_HASH").is_some_and(|name| name == "sha256") { 64 } else { 40 }
}
