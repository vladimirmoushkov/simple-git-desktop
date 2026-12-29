//! The sign-in for large files that a server gives over SSH (`git-lfs-authenticate`): a push and a download with it, and every way
//! in which the program that is asked may fail.
//!
//! The ssh is this test program under the name `ssh`: it does what the files in its folder say, on every system, and connects to
//! nothing. Neither a key, an agent nor an ssh configuration is read. The server of the large files is one of this test, on
//! 127.0.0.1 with a certificate made here; a proxy of this test leads the name `lfs.test` to it.

mod common;

use common::{Sandbox, run};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use sgd_core::{Cancel, Git};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const SETTINGS: &str = "[protocol \"file\"]\n\tallow = always\n";
const TYPE: &str = "application/vnd.git-lfs+json";
const TOKEN: &str = "made-up-token-of-the-server";
/// `ann:not-a-real-password`, as Basic has them.
const PAIR: &str = "Basic YW5uOm5vdC1hLXJlYWwtcGFzc3dvcmQ=";
const HOST: &str = "lfs.test";
/// Names the folder of the stand-in, and the Git that it starts for a push.
const STAND_IN: &str = "SGD_TEST_LFS_SSH";
const GIT: &str = "SGD_TEST_LFS_SSH_GIT";

// ------------------------------------------------------------------------------------------------- the ssh

/// Runs before the tests do, and ends the process when it was started as the stand-in.
#[used]
#[cfg_attr(target_os = "linux", unsafe(link_section = ".init_array"))]
#[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,__mod_init_func"))]
#[cfg_attr(windows, unsafe(link_section = ".CRT$XCU"))]
static FIRST: extern "C" fn() = {
    extern "C" fn first() {
        if let Some(folder) = std::env::var_os(STAND_IN)
            && std::env::current_exe().is_ok_and(|own| own.file_stem().is_some_and(|name| name == "ssh"))
        {
            std::process::exit(stands_in(Path::new(&folder)));
        }
    }
    first
};

/// `out`, `err` and `code` say what it prints and how it ends; `does` is empty, `hangs`, `writes` or `asks`,
/// which is a person who types for a while before anything is printed.
fn stands_in(folder: &Path) -> i32 {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let asked = arguments.last().cloned().unwrap_or_default();
    if arguments == ["-V"] || arguments.iter().any(|argument| argument == "-G") {
        return 1;
    }
    let mut calls = std::fs::File::options().append(true).create(true).open(folder.join("calls")).unwrap();
    calls.write_all(format!("{}\n", arguments.join("\t")).as_bytes()).unwrap();
    if !asked.starts_with("git-lfs-authenticate") {
        // (a push: the other side is a folder of this test)
        let (command, path) = asked.split_once(' ').unwrap();
        let mut git = Command::new(std::env::var_os(GIT).unwrap());
        let path = path.trim_matches('\'');
        // (`/C:/r.git`: a server on Windows takes the slash off)
        let path = if cfg!(windows) { path.trim_start_matches('/') } else { path };
        git.args([command.trim_start_matches("git-"), path]).env_remove("GIT_PROTOCOL");
        return git.status().unwrap().code().unwrap_or(1);
    }
    // (held until this process is gone, however it ends)
    let alive = to_be_locked(folder);
    alive.lock().unwrap();
    std::fs::write(folder.join("began"), "").unwrap();
    let read = |name: &str| std::fs::read_to_string(folder.join(name)).unwrap_or_default();
    if read("does") == "asks" {
        std::thread::sleep(Duration::from_secs(4));
    }
    print!("{}", read("out"));
    eprint!("{}", read("err"));
    let _ = std::io::stdout().flush();
    match read("does").as_str() {
        "hangs" => std::thread::sleep(Duration::from_secs(60)),
        "writes" => while std::io::stdout().write_all(&[b' '; 4096]).is_ok() {},
        _ => {}
    }
    read("code").parse().unwrap_or(0)
}

/// Windows locks no file that is open for appending only.
fn to_be_locked(folder: &Path) -> std::fs::File {
    std::fs::File::options().write(true).create(true).truncate(false).open(folder.join("alive")).unwrap()
}

struct Ssh(PathBuf);

impl Ssh {
    fn new(folder: PathBuf) -> Ssh {
        std::fs::create_dir_all(&folder).unwrap();
        let own = std::env::current_exe().unwrap();
        let program = folder.join(if cfg!(windows) { "ssh.exe" } else { "ssh" });
        // (Windows may not remove another name of a program that runs, and this one does)
        if cfg!(windows) || std::fs::hard_link(&own, &program).is_err() {
            std::fs::copy(&own, &program).unwrap();
        }
        Ssh(folder)
    }

    fn program(&self) -> String {
        text(&self.0.join(if cfg!(windows) { "ssh.exe" } else { "ssh" }))
    }

    fn says(&self, out: &str, err: &str, code: i32, does: &str) {
        for (name, text) in [("out", out), ("err", err), ("code", &code.to_string()), ("does", does)] {
            std::fs::write(self.0.join(name), text).unwrap();
        }
        let _ = std::fs::remove_file(self.0.join("began"));
    }

    /// The command lines for a sign-in since the last call.
    fn asked(&self) -> Vec<String> {
        let calls = std::fs::read_to_string(self.0.join("calls")).unwrap_or_default();
        let _ = std::fs::remove_file(self.0.join("calls"));
        calls.lines().filter(|line| line.contains("git-lfs-authenticate")).map(String::from).collect()
    }

    fn has_ended(&self, name: &str) {
        let alive = to_be_locked(&self.0);
        // (Windows may give the lock of a program that was ended back a little later; none of them ends by itself so soon)
        let until = Instant::now() + Duration::from_secs(u64::from(cfg!(windows)));
        while alive.try_lock().is_err() {
            assert!(Instant::now() < until, "{name}: the program still runs");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

// ------------------------------------------------------------------------------------------------- the server

#[derive(Default)]
struct Shared {
    objects: BTreeMap<String, Vec<u8>>,
    /// The only `Authorization` that is let in.
    takes: String,
    /// Method, path, `Authorization`, and whether a header of the person was there.
    seen: Vec<(String, String, String, bool)>,
}

struct Server {
    proxy: u16,
    shared: Arc<Mutex<Shared>>,
}

/// The certificate is for `lfs.test`, and nobody vouches for it.
#[allow(deprecated)] // (for having no post-quantum key exchange, which a test needs none of)
fn certificate() -> &'static (Vec<u8>, Arc<ServerConfig>) {
    static MADE: OnceLock<(Vec<u8>, Arc<ServerConfig>)> = OnceLock::new();
    MADE.get_or_init(|| {
        let folder = Sandbox::new("lfs_ssh_certificate");
        let at = |name: &str| folder.path(&[name]).to_str().unwrap().to_string();
        let openssl = |arguments: &[&str]| {
            let output = Command::new("openssl").args(arguments).output().expect("openssl is needed for these tests");
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        };
        let text = "[req]\ndistinguished_name=name\nx509_extensions=server\n[name]\n[server]\n\
                    subjectAltName=DNS:lfs.test\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n";
        std::fs::write(at("cnf"), text).unwrap();
        let (cnf, key, pem, key_der, der) = (at("cnf"), at("key"), at("pem"), at("key.der"), at("der"));
        let new =
            ["req", "-config", &cnf, "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=lfs.test"];
        openssl(&[&new[..], &["-keyout", &key, "-out", &pem]].concat());
        openssl(&["pkcs8", "-topk8", "-nocrypt", "-in", &key, "-outform", "DER", "-out", &key_der]);
        openssl(&["x509", "-in", &pem, "-outform", "DER", "-out", &der]);
        let der = std::fs::read(der).unwrap();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(std::fs::read(key_der).unwrap()));
        let config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(der.clone())], key)
            .unwrap();
        (der, Arc::new(config))
    })
}

fn listens(serve: impl Fn(TcpStream) + Send + Sync + 'static) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let serve = Arc::new(serve);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let serve = serve.clone();
            std::thread::spawn(move || serve(stream));
        }
    });
    port
}

impl Server {
    fn new() -> Server {
        let shared: Arc<Mutex<Shared>> = Arc::default();
        let theirs = shared.clone();
        let tls = certificate().1.clone();
        let port = listens(move |socket| {
            let stream = StreamOwned::new(ServerConnection::new(tls.clone()).unwrap(), socket);
            serve(BufReader::new(stream), &theirs);
        });
        // (it leads every name there)
        let proxy = listens(move |stream| {
            let mut from = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::from("-");
            while !line.trim().is_empty() {
                line.clear();
                if from.read_line(&mut line).is_err() {
                    return;
                }
            }
            let mut stream = stream;
            let Ok(mut there) = TcpStream::connect(("127.0.0.1", port)) else { return };
            if stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").is_err() {
                return;
            }
            let (mut back, mut to) = (there.try_clone().unwrap(), stream.try_clone().unwrap());
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut back, &mut to);
                let _ = to.shutdown(std::net::Shutdown::Both);
            });
            let _ = std::io::copy(&mut from, &mut there);
            let _ = there.shutdown(std::net::Shutdown::Both);
        });
        Server { proxy, shared }
    }

    fn takes(&self, authorization: &str) {
        self.shared.lock().unwrap().takes = authorization.to_string();
    }

    fn seen(&self) -> Vec<(String, String, String, bool)> {
        std::mem::take(&mut self.shared.lock().unwrap().seen)
    }

    fn count(&self) -> usize {
        self.shared.lock().unwrap().objects.len()
    }
}

fn serve(mut stream: BufReader<StreamOwned<ServerConnection, TcpStream>>, shared: &Mutex<Shared>) -> Option<()> {
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let mut words = line.split_whitespace();
        let (method, path) = (words.next()?.to_string(), words.next()?.to_string());
        let mut headers = HashMap::new();
        loop {
            let mut line = String::new();
            stream.read_line(&mut line).ok()?;
            let Some((name, value)) = line.trim_end().split_once(':') else { break };
            headers.insert(name.to_ascii_lowercase(), value.trim().to_string());
        }
        let length = headers.get("content-length").and_then(|value| value.parse().ok()).unwrap_or(0);
        let mut body = vec![0; length];
        stream.read_exact(&mut body).ok()?;
        let mut shared = shared.lock().unwrap();
        let given = headers.get("authorization").cloned().unwrap_or_default();
        shared.seen.push((method.clone(), path.clone(), given.clone(), headers.contains_key("x-own")));
        let mut answer = |status: &str, body: &[u8]| {
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {TYPE}\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            let to = stream.get_mut();
            to.write_all(head.as_bytes()).and_then(|()| to.write_all(body)).and_then(|()| to.flush()).ok()
        };
        if given != shared.takes {
            answer("401 No", b"{}")?;
            continue;
        }
        let oid = path.rsplit('/').next()?.to_string();
        if method == "PUT" {
            shared.objects.insert(oid, body);
            answer("200 OK", b"")?;
        } else if method == "GET" {
            answer("200 OK", &shared.objects[&oid])?;
        } else {
            let body = String::from_utf8(body).ok()?;
            let is_upload = body.contains("\"operation\":\"upload\"");
            let one = |rest: &str| {
                let oid = &rest[..64];
                let size: String = body[body.find(oid).unwrap()..]
                    .split("\"size\":")
                    .nth(1)
                    .unwrap()
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect();
                let action = if is_upload { "upload" } else { "download" };
                match is_upload && shared.objects.contains_key(oid) {
                    true => format!("{{\"oid\":\"{oid}\",\"size\":{size}}}"),
                    false => format!(
                        "{{\"oid\":\"{oid}\",\"size\":{size},\"actions\":{{\"{action}\":{{\"href\":\"https://{HOST}/o/{oid}\"}}}}}}"
                    ),
                }
            };
            // (serde writes the names of a small object in the order of the alphabet)
            let objects: Vec<String> = body.split("\"oid\":\"").skip(1).map(one).collect();
            answer("200 OK", format!("{{\"transfer\":\"basic\",\"objects\":[{}]}}", objects.join(",")).as_bytes())?;
        }
    }
}

// ------------------------------------------------------------------------------------------------- a case

struct Case {
    sandbox: Sandbox,
    server: Server,
    ssh: Ssh,
    remote: PathBuf,
}

/// Which connection the transport makes: with the stand-in, or its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum By {
    TheProgram,
    TheBuiltIn,
}

impl Case {
    fn new(name: &str) -> Case {
        common::begin_with(SETTINGS);
        let sandbox = Sandbox::new(name);
        let ssh = Ssh::new(sandbox.path(&["bin"]));
        let remote = sandbox.path(&["r.git"]);
        run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", &text(&remote)]);
        Case { ssh, server: Server::new(), remote, sandbox }
    }

    /// The address of the remote over SSH.
    fn address(&self) -> String {
        let path = text(&self.remote);
        format!("ssh://ann@{HOST}:2222/{}", path.trim_start_matches('/'))
    }

    /// The path as the server gets it.
    fn path(&self) -> String {
        format!("/{}", text(&self.remote).trim_start_matches('/'))
    }

    fn engine(&self, by: By) -> Git {
        self.engine_that_finds(by, &self.ssh.0)
    }

    /// `folder` is the first place where a program is looked for, and the only one when it is not the stand-in's.
    fn engine_that_finds(&self, by: By, folder: &Path) -> Git {
        let git = text(&common::git_executable());
        let folder = folder.to_str().unwrap().to_string();
        let mut variables = vec![
            (STAND_IN.to_string(), self.ssh.0.to_str().unwrap().to_string()),
            (GIT.to_string(), git),
            // (no ssh but this one can be found)
            ("PATH".to_string(), folder.clone()),
        ];
        if cfg!(windows) && folder != self.ssh.0.to_str().unwrap() {
            // (where the system and Git for Windows keep theirs, which is looked at after PATH; a program that starts gets no such
            // SystemRoot, as Windows' own libraries need it)
            variables
                .extend(["SystemRoot", "ProgramFiles", "LOCALAPPDATA"].map(|name| (name.to_string(), folder.clone())));
            variables.push(("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()));
        }
        if by == By::TheProgram {
            variables.push(("GIT_SSH".to_string(), self.ssh.program()));
            variables.push(("GIT_SSH_VARIANT".to_string(), "ssh".to_string()));
        }
        let git = common::native(variables);
        git.trust_certificate(HOST, 443, &certificate().0);
        git
    }

    fn uses_the_server(&self, folder: &Path) {
        run(folder, &["config", "http.proxy", &format!("http://127.0.0.1:{}", self.server.proxy)]);
        run(folder, &["config", "core.hooksPath", &text(&folder.join(".git/HEAD"))]);
    }

    /// A working folder whose last commit has two large files that nobody has yet.
    fn work(&self, git: &Git) -> PathBuf {
        let folder = self.sandbox.init("work");
        run(&folder, &["remote", "add", "origin", &self.address()]);
        self.uses_the_server(&folder);
        self.sandbox.write(&folder, ".gitattributes", "*.bin filter=lfs -text\n");
        self.sandbox.write_bytes(&folder, "a.bin", &[1; 5_000]);
        self.sandbox.write_bytes(&folder, "b.bin", &[2; 6_000]);
        let at = git.open(&folder).unwrap();
        git.stage(&at, &git.status(&at).unwrap().changes).unwrap();
        run(&folder, &["commit", "--quiet", "-m", "large files"]);
        folder
    }

    /// A copy that has the pointers only. The server has the contents.
    fn copy(&self, from: &Path) -> PathBuf {
        let folder = self.sandbox.path(&["copy"]);
        run(&self.sandbox.root, &["clone", "--quiet", &text(from), &text(&folder)]);
        run(&folder, &["remote", "set-url", "origin", &self.address()]);
        self.uses_the_server(&folder);
        for content in [vec![1; 5_000], vec![2; 6_000]] {
            use sha2::Digest;
            let oid: String = sha2::Sha256::digest(&content).iter().map(|byte| format!("{byte:02x}")).collect();
            self.server.shared.lock().unwrap().objects.insert(oid, content);
        }
        folder
    }

    fn gives(&self) {
        self.ssh.says(&answer(&format!("https://{HOST}/given")), "", 0, "");
        self.server.takes(&format!("RemoteAuth {TOKEN}"));
    }
}

/// The files hold their pointers again, and the index says so. After a download it has the sizes of the contents, and
/// `git checkout -f` leaves such a file alone, except when the index was written in the same second.
fn only_the_pointers(copy: &Path) {
    for file in ["a.bin", "b.bin"] {
        std::fs::write(copy.join(file), run(copy, &["show", &format!("HEAD:{file}")])).unwrap();
    }
    run(copy, &["add", "a.bin", "b.bin"]);
    assert_eq!(run(copy, &["diff", "--cached", "--name-only"]), "");
}

fn answer(href: &str) -> String {
    format!("{{\"href\":\"{href}\",\"header\":{{\"Authorization\":\"RemoteAuth {TOKEN}\"}},\"expires_in\":600}}")
}

fn push(git: &Git, folder: &Path, cancel: &Cancel) -> anyhow::Result<Vec<String>> {
    git.push_noticing(&git.open(folder).unwrap(), "main", Some("origin"), None, cancel, None)
}

fn is_whole(folder: &Path) {
    assert!(std::fs::read(folder.join("a.bin")).unwrap() == [1; 5_000]);
    assert!(std::fs::read(folder.join("b.bin")).unwrap() == [2; 6_000]);
}

// ------------------------------------------------------------------------------------------------- the rows

/// One question for a push and for a download, whatever the number of files and of rounds; its answer goes with everything that
/// goes to that server, and nothing of the person's does.
#[test]
fn large_files_go_with_the_sign_in_that_the_server_gave_over_ssh() {
    let case = Case::new("lfs_ssh_signed_in");
    let git = case.engine(By::TheProgram);
    let folder = case.work(&git);
    case.gives();
    git.set_session_credential(&format!("https://{HOST}/given"), "ann", "not-a-real-password");
    run(&folder, &["config", &format!("http.https://{HOST}/.extraHeader"), "X-Own: not-a-real-key"]);
    assert_eq!(push(&git, &folder, &Cancel::new()).unwrap(), [] as [String; 0]);
    let asked = case.ssh.asked();
    let wanted = format!("-p\t2222\tann@{HOST}\tgit-lfs-authenticate {} upload", case.path());
    // (a path with a colon, as each has on Windows, goes in quotes: `the_question_is_the_one_of_git_lfs`)
    assert!(asked.len() == 1 && asked[0].replace('\'', "").ends_with(&wanted), "{asked:?}\n{wanted}");
    assert_eq!(run(&case.remote, &["rev-parse", "main"]), run(&folder, &["rev-parse", "main"]));
    assert_eq!(case.server.count(), 2);
    let seen = case.server.seen();
    assert!(seen.iter().all(|(.., given, own)| *given == format!("RemoteAuth {TOKEN}") && !own), "{seen:?}");
    assert!(seen.iter().any(|(method, ..)| method == "PUT") && seen[0].1 == "/given/objects/batch", "{seen:?}");

    let copy = case.copy(&folder);
    let done = git.download_large_files(&git.open(&copy).unwrap(), None, &Cancel::new()).unwrap();
    assert_eq!((done.written, done.notices), (vec!["a.bin".to_string(), "b.bin".to_string()], vec![]));
    is_whole(&copy);
    let asked = case.ssh.asked();
    assert!(asked.len() == 1 && asked[0].ends_with(" download"), "{asked:?}");
    let seen = case.server.seen();
    assert!(seen.iter().all(|(.., given, _)| *given == format!("RemoteAuth {TOKEN}")), "{seen:?}");
    case.ssh.has_ended("the end");
}

/// Git with git-lfs puts the same question to the program: the options, the server and the command are the same words.
#[test]
fn the_question_is_the_one_of_git_lfs() {
    let case = Case::new("lfs_ssh_twin");
    let version = common::command().args(["lfs", "version"]).output();
    assert!(version.is_ok_and(|out| out.status.success()), "git-lfs is needed on the PATH for these tests");
    let git = case.engine(By::TheProgram);
    let folder = case.work(&git);
    case.ssh.says("", "no\n", 1, "");
    let end = |line: &String| line[line.find("-p\t").unwrap()..].to_string();
    // (git-lfs looks for a program with a path in it at that place only where the path has the system's own separator. On Windows
    // it would go through PATH for `C:/.../ssh.exe`.)
    let program = case.ssh.program().replace('/', std::path::MAIN_SEPARATOR_STR);
    let mut addresses = vec![case.address()];
    // (which characters go without quotes is a rule of git-lfs: a server may compare the text)
    let paths = ["r.git", "b's/$(x).git", "A-z_0@.git", "C:/r.git", "a+b", "a!b", "a~b", "a=b", "a,b", "a%b", "é"];
    addresses.extend(paths.map(|path| format!("ssh://ann@{HOST}:2222/o/{}", path.replace('%', "%25"))));
    for address in addresses {
        run(&folder, &["config", "lfs.url", &address]);
        push(&git, &folder, &Cancel::new()).unwrap_err();
        let ours = case.ssh.asked();
        let theirs = common::command()
            .current_dir(&folder)
            .args(["-c", "lfs.sshtransfer=never", "-c", "lfs.locksverify=false", "lfs", "push", "origin", "main"])
            .env("GIT_SSH", &program)
            .env("GIT_TRACE", "1")
            .env_remove("GIT_TRANSFER_TRACE")
            .env(STAND_IN, &case.ssh.0)
            .env(GIT, common::git_executable())
            .output()
            .unwrap();
        let calls = std::fs::read_to_string(case.ssh.0.join("calls")).unwrap_or_default();
        let said = format!(
            "{address}\ngit-lfs ended with {:?}\nstdout: {}\nstderr: {}\ncalls of the program: {calls}",
            theirs.status.code(),
            String::from_utf8_lossy(&theirs.stdout),
            String::from_utf8_lossy(&theirs.stderr)
        );
        assert!(!theirs.status.success(), "{said}");
        let theirs = case.ssh.asked();
        assert_eq!(ours.len(), 1, "{address}");
        assert!(!theirs.is_empty(), "git-lfs did not ask for a sign-in: {said}");
        assert_eq!(end(&ours[0]), end(&theirs[0]), "{said}");
    }
}

/// Every failure ends the push and the download with a message, nothing is changed anywhere, nothing of the answer is in the
/// message, and the program is gone.
#[test]
fn a_program_that_fails_changes_nothing_and_is_gone() {
    let case = Case::new("lfs_ssh_fails");
    let git = case.engine(By::TheProgram);
    let folder = case.work(&git);
    let copy = case.copy(&folder);
    let pointer = std::fs::read(copy.join("a.bin")).unwrap();
    git.set_network_timeouts(Duration::from_secs(5), Duration::from_millis(1_500));
    let bad = format!("{{\"href\":\"https://{HOST}/x\",\"header\":{{\"Host\":\"{TOKEN}\"}}}}");
    let plain = answer(&format!("http://{HOST}/given"));
    let not_json = format!("Welcome, {TOKEN}\n");
    for (name, out, err, code, does, wanted) in [
        ("denied", "", "ann@lfs.test: Permission denied (publickey).\n", 255, "", "Permission denied (publickey)"),
        ("not allowed", "", "ERROR: no such repository\n", 1, "", "no such repository"),
        ("a tool of its own is missing", "", "ssh: line 4: env: command not found\nno key\n", 1, "", "no key"),
        ("no sign-in", not_json.as_str(), "", 0, "", "something that is no sign-in"),
        ("without encryption", plain.as_str(), "", 0, "", "without encryption"),
        ("a header of ours", bad.as_str(), "", 0, "", "a header that can't be sent"),
        ("it hangs", "{", "", 0, "hangs", "did not answer in time"),
        ("it writes on", "{", "", 0, "writes", "far more than a sign-in"),
        ("it repeats the answer", not_json.as_str(), "made-up-token-of-the-server\n", 1, "", "gave none"),
    ] {
        case.ssh.says(out, err, code, does);
        let pushed = push(&git, &folder, &Cancel::new()).map(|_| ());
        let downloaded = git.download_large_files(&git.open(&copy).unwrap(), None, &Cancel::new()).map(|_| ());
        for (what, done) in [("push", pushed), ("download", downloaded)] {
            let error = done.expect_err(name);
            let said = format!("{error:#} {error:?}");
            assert!(said.contains(wanted), "{name}, {what}: {said}");
            assert!(!said.contains(TOKEN) && !said.contains("/given"), "{name}, {what}: {said}");
            assert!(sgd_core::needs_sign_in(&error).is_none(), "{name}, {what}: {said}");
        }
        case.ssh.has_ended(name);
        assert_eq!(case.ssh.asked().len(), 2, "{name}: each operation asks once");
        assert_eq!(run(&case.remote, &["for-each-ref"]), "", "{name}");
        assert!(std::fs::read(copy.join("a.bin")).unwrap() == pointer, "{name}");
        assert!(case.server.seen().is_empty(), "{name}: the server of the large files was asked");
    }
}

/// The person's own program may ask for a passphrase in a window of its own: there is no limit before the server's first answer, as
/// for a connection. The program that only stands beside the built-in connection has the limit from its start.
#[test]
fn a_person_who_types_for_long_is_waited_for() {
    let case = Case::new("lfs_ssh_types");
    let git = case.engine(By::TheProgram);
    let folder = case.work(&git);
    let copy = case.copy(&folder);
    case.gives();
    std::fs::write(case.ssh.0.join("does"), "asks").unwrap();
    let limit = Duration::from_millis(1_500);
    git.set_network_timeouts(Duration::from_secs(5), limit);
    let began = Instant::now();
    push(&git, &folder, &Cancel::new()).unwrap();
    assert!(began.elapsed() > limit * 2, "the premise");
    let git = case.engine(By::TheBuiltIn);
    git.set_network_timeouts(Duration::from_secs(5), limit);
    let error = git.download_large_files(&git.open(&copy).unwrap(), None, &Cancel::new()).unwrap_err();
    assert!(format!("{error:#}").contains("did not answer in time"), "{error:#}");
    case.ssh.has_ended("the end");
}

#[test]
fn a_cancel_ends_the_program_at_once() {
    let case = Case::new("lfs_ssh_cancel");
    let git = case.engine(By::TheProgram);
    let folder = case.work(&git);
    case.ssh.says("", "", 0, "hangs");
    let cancel = Cancel::new();
    let (theirs, began) = (cancel.clone(), case.ssh.0.join("began"));
    let person = std::thread::spawn(move || {
        while !began.exists() {
            std::thread::sleep(Duration::from_millis(5));
        }
        theirs.cancel();
        Instant::now()
    });
    let error = push(&git, &folder, &cancel).unwrap_err();
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
    assert!(person.join().unwrap().elapsed() < Duration::from_secs(20));
    case.ssh.has_ended("cancel");
    assert_eq!(run(&case.remote, &["for-each-ref"]), "");
    assert!(!git.write_in_progress(&git.open(&folder).unwrap()));
}

/// Without the command the server is asked over https as it always was, and nobody hears of it. Where the app makes the
/// connection itself and the program can't, that is said once.
#[test]
fn without_a_sign_in_over_ssh_the_server_is_asked_over_https() {
    let case = Case::new("lfs_ssh_https");
    let git = case.engine(By::TheProgram);
    let folder = case.work(&git);
    let denied = "ann@lfs.test: Permission denied (publickey).\n";
    let none = "sh: git-lfs-authenticate: not found\n";
    let other = "fatal: unrecognized command 'git-lfs-authenticate x upload'\n";
    let copy = case.copy(&folder);
    case.server.takes(PAIR);
    for (by, err, code, says) in [
        (By::TheProgram, none, 127, None),
        (By::TheProgram, other, 128, None),
        (By::TheProgram, "", 0, None),
        (By::TheBuiltIn, none, 127, None),
        (By::TheBuiltIn, denied, 255, Some("was not let in")),
    ] {
        let name = format!("{by:?} {code}");
        case.ssh.says("", err, code, "");
        let _ = std::fs::remove_dir_all(copy.join(".git/lfs"));
        only_the_pointers(&copy);
        // (nobody has signed in yet: the question says why it is asked)
        let git = case.engine(by);
        let at = git.open(&copy).unwrap();
        let error = git.download_large_files(&at, None, &Cancel::new()).unwrap_err();
        let asks = sgd_core::needs_sign_in(&error).unwrap_or_else(|| panic!("{name}: {error:#}")).clone();
        assert!(asks.large_files.is_some() && asks.host == HOST, "{name}: {asks:?}");
        assert_eq!(says.map(|says| format!("{error:#}").contains(says)), says.map(|_| true), "{name}: {error:#}");
        git.set_session_credential(&asks.url, "ann", "not-a-real-password");
        let done = git.download_large_files(&at, None, &Cancel::new()).unwrap();
        is_whole(&copy);
        match says {
            None => assert!(done.notices.is_empty(), "{name}: {:?}", done.notices),
            Some(says) => {
                assert!(done.notices.len() == 1 && done.notices[0].contains(says), "{name}: {:?}", done.notices)
            }
        }
        case.ssh.has_ended(&name);
    }
    // the server can't be reached over https either: the reason of the program is told too
    let nobody = listens(drop);
    run(&copy, &["config", "http.proxy", &format!("http://127.0.0.1:{nobody}")]);
    let _ = std::fs::remove_dir_all(copy.join(".git/lfs"));
    only_the_pointers(&copy);
    for (by, err, code, says) in [
        (By::TheBuiltIn, denied, 255, Some("your ssh program was not let in")),
        (By::TheProgram, "sh: other-ssh: not found\n", 127, Some("ended with \"sh: other-ssh: not found\"")),
        (By::TheProgram, none, 127, None),
    ] {
        case.ssh.says("", err, code, "");
        let git = case.engine(by);
        let error = git.download_large_files(&git.open(&copy).unwrap(), None, &Cancel::new()).unwrap_err();
        let said = format!("{error:#}");
        assert!(sgd_core::needs_sign_in(&error).is_none(), "{said}");
        assert!(says.is_none_or(|says| said.contains(says)), "{said}");
        assert_eq!(said.contains("no sign-in for them over SSH"), says.is_some(), "{said}");
    }
    case.uses_the_server(&copy);
    // a computer without an ssh program
    let nothing = case.sandbox.path(&["nothing"]);
    std::fs::create_dir(&nothing).unwrap();
    let _ = std::fs::remove_dir_all(copy.join(".git/lfs"));
    only_the_pointers(&copy);
    let git = case.engine_that_finds(By::TheBuiltIn, &nothing);
    let error = git.download_large_files(&git.open(&copy).unwrap(), None, &Cancel::new()).unwrap_err();
    let said = format!("{error:#}");
    assert!(sgd_core::needs_sign_in(&error).is_some() && said.contains("no ssh program was found"), "{said}");
}

/// An SSH address that only the repository names starts nothing.
#[test]
fn an_ssh_address_of_the_repository_starts_no_program() {
    let case = Case::new("lfs_ssh_repository");
    let git = case.engine(By::TheProgram);
    let folder = case.work(&git);
    case.gives();
    case.sandbox.write(&folder, ".lfsconfig", "[lfs]\n\turl = ssh://bob@other.test/x.git\n");
    run(&folder, &["add", ".lfsconfig"]);
    run(&folder, &["commit", "--quiet", "-m", "names a server"]);
    let error = push(&git, &folder, &Cancel::new()).unwrap_err();
    assert!(format!("{error:#}").contains("lfs.url in .lfsconfig"), "{error:#}");
    assert!(case.ssh.asked().is_empty() && case.server.seen().is_empty());
    assert_eq!(run(&case.remote, &["for-each-ref"]), "");
}

/// Every operation that can download large files passes the notice on, once, also where it writes the files of several commits.
#[test]
fn each_operation_says_once_that_there_was_no_sign_in_over_ssh() {
    let case = Case::new("lfs_ssh_notice");
    let git = case.engine(By::TheBuiltIn);
    let folder = case.work(&git);
    let copy = case.copy(&folder);
    case.server.takes(PAIR);
    case.ssh.says("", "ann@lfs.test: Permission denied (publickey).\n", 255, "");
    // `none` has no large file, `both` gets them in two commits, and the stash has one
    run(&copy, &["checkout", "--quiet", "-b", "none"]);
    run(&copy, &["rm", "--quiet", "a.bin", "b.bin"]);
    run(&copy, &["commit", "--quiet", "-m", "without them"]);
    run(&copy, &["checkout", "--quiet", "-b", "both"]);
    let mut picks = Vec::new();
    for file in ["a.bin", "b.bin"] {
        run(&copy, &["checkout", "main", "--", file]);
        run(&copy, &["commit", "--quiet", "-m", file]);
        picks.push(run(&copy, &["rev-parse", "HEAD"]).trim().to_string());
    }
    run(&copy, &["checkout", "--quiet", "none"]);
    run(&copy, &["checkout", "main", "--", "a.bin"]);
    run(&copy, &["stash", "push", "--quiet"]);
    let none = run(&copy, &["rev-parse", "none"]).trim().to_string();
    let at = git.open(&copy).unwrap();
    let cancel = Cancel::new();
    let error = git.switch_noticing(&at, "both", None, &cancel).unwrap_err();
    let asks = sgd_core::needs_sign_in(&error).unwrap_or_else(|| panic!("{error:#}")).clone();
    git.set_session_credential(&asks.url, "ann", "not-a-real-password");
    let stash = git.stashes(&at).unwrap().remove(0);
    type Operation<'a> = &'a dyn Fn() -> anyhow::Result<Vec<String>>;
    let operations: [(&str, Operation<'_>); 4] = [
        ("switch", &|| git.switch_noticing(&at, "both", None, &cancel)),
        ("merge", &|| git.merge_branch_noticing(&at, "work", &none, "both", None, &cancel)),
        ("cherry-pick", &|| Ok(git.cherry_pick(&at, &picks, &Default::default(), None, &cancel)?.notices)),
        ("stash", &|| Ok(git.apply_stash(&at, &stash, false, &cancel)?.notices)),
    ];
    for (name, operation) in operations {
        run(&copy, &["checkout", "--quiet", "-f", "-B", "work", "none"]);
        let _ = std::fs::remove_dir_all(copy.join(".git/lfs"));
        case.ssh.asked();
        let notices = operation().unwrap_or_else(|error| panic!("{name}: {error:#}"));
        assert!(std::fs::read(copy.join("a.bin")).unwrap() == [1; 5_000], "{name}");
        assert!(notices.len() == 1 && notices[0].contains("was not let in"), "{name}: {notices:?}");
        assert_eq!(case.ssh.asked().len(), 1, "{name}");
    }
}
