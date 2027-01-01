//! A server (or something on the way) that puts an authentication challenge in an answer that refuses nothing: beside the
//! `200` of the advertisement, in a redirect, or beside the answer to a POST. Git ignores it. libgit2's own HTTP client went
//! to answer it in the next request, found that it has no sign-in, and read through a null pointer: the server ended the app
//! (signal 11).
//!
//! The engine runs in a child process. The server is in this one, so what proves that the child came past the challenge is what
//! the server saw: requests after the answer that carried it. Git does the same against the same server.
//!
//! Further down: which sign-ins the engine can answer, and a server or a proxy that closes a connection it kept open.
//!
//! Not on Windows: WinHTTP reads the challenges there, and MinGit has no `git http-backend` to serve with.
#![cfg(unix)]

mod common;

use common::Sandbox;
use sgd_core::{Cancel, CredentialStore, StoredCredential};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Beside the `200` of `info/refs`; the POST follows.
    Advertisement,
    /// In the `301` of the first request; the request to the new place follows.
    Redirect,
    /// Beside the `200` of a POST of a negotiation that needs several.
    Post,
}

/// What the server saw: each request line, whether it carried a sign-in, and whether its answer had the challenge.
#[derive(Debug, Clone)]
struct Seen {
    line: String,
    signed: bool,
    challenged: bool,
}

struct Server {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Server {
    /// Serves the bare repositories below `root` through `git http-backend` on 127.0.0.1, on connections that stay open.
    fn start(root: &Path, place: Place, headers: &[&str]) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (log, root) = (seen.clone(), root.to_path_buf());
        let headers: String = headers.iter().map(|header| format!("{header}\r\n")).collect();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (log, root, headers) = (log.clone(), root.clone(), headers.clone());
                std::thread::spawn(move || serve(stream, &root, place, &headers, &log));
            }
        });
        Server { port, seen }
    }

    fn take(&self) -> Vec<Seen> {
        std::mem::take(&mut self.seen.lock().unwrap())
    }
}

fn serve(stream: TcpStream, root: &Path, place: Place, headers: &str, log: &Mutex<Vec<Seen>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut stream = stream;
    while let Some((line, fields, body)) = read_request(&mut reader) {
        let field =
            |name: &str| fields.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str());
        let mut words = line.split(' ');
        let (method, target) = (words.next().unwrap(), words.next().unwrap());
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let moved = path.strip_prefix("/moved");
        let challenged = match place {
            Place::Advertisement => method == "GET",
            Place::Redirect => moved.is_some(),
            Place::Post => method == "POST",
        };
        log.lock().unwrap().push(Seen {
            line: line.clone(),
            signed: field("Authorization").is_some() || field("Proxy-Authorization").is_some(),
            challenged,
        });
        let more = if challenged { headers } else { "" };
        let reply = match moved {
            Some(rest) => format!("HTTP/1.1 301 Moved\r\nLocation: {rest}?{query}\r\n{more}Content-Length: 0\r\n\r\n")
                .into_bytes(),
            None => {
                let (fields, payload) = backend(root, method, path, query, &field, &body);
                let head = format!("HTTP/1.1 200 OK\r\n{fields}{more}Content-Length: {}\r\n\r\n", payload.len());
                [head.into_bytes(), payload].concat()
            }
        };
        if stream.write_all(&reply).is_err() {
            return;
        }
    }
}

type Request = (String, Vec<(String, String)>, Vec<u8>);

fn read_request(reader: &mut BufReader<TcpStream>) -> Option<Request> {
    let mut line = || {
        let mut text = String::new();
        (reader.read_line(&mut text).ok()? > 0).then(|| text.trim_end().to_string())
    };
    let first = line()?;
    let mut fields = Vec::new();
    loop {
        let text = line()?;
        let Some((name, value)) = text.split_once(':') else { break };
        fields.push((name.to_string(), value.trim().to_string()));
    }
    let field = |name: &str| fields.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value);
    let mut body = Vec::new();
    if field("Transfer-Encoding").is_some() {
        loop {
            let mut size = String::new();
            reader.read_line(&mut size).ok()?;
            let size = u64::from_str_radix(size.trim(), 16).ok()?;
            reader.by_ref().take(size).read_to_end(&mut body).ok()?;
            let mut end = String::new();
            reader.read_line(&mut end).ok()?;
            if size == 0 {
                break;
            }
        }
    } else if let Some(length) = field("Content-Length") {
        reader.by_ref().take(length.parse().ok()?).read_to_end(&mut body).ok()?;
    }
    Some((first, fields, body))
}

/// The answer of `git http-backend`: its header lines and the body.
fn backend<'a>(
    root: &Path,
    method: &str,
    path: &str,
    query: &str,
    field: &dyn Fn(&str) -> Option<&'a str>,
    body: &[u8],
) -> (String, Vec<u8>) {
    let mut command = common::command();
    command
        .arg("http-backend")
        .env("GIT_PROJECT_ROOT", root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REQUEST_METHOD", method)
        .env("PATH_INFO", path)
        .env("QUERY_STRING", query)
        .env("CONTENT_TYPE", field("Content-Type").unwrap_or(""))
        .env("CONTENT_LENGTH", body.len().to_string())
        .env("HTTP_CONTENT_ENCODING", field("Content-Encoding").unwrap_or(""))
        .env("REMOTE_ADDR", "127.0.0.1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let body = body.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = input.write_all(&body);
    });
    let output = child.wait_with_output().unwrap().stdout;
    writer.join().unwrap();
    let end = output.windows(4).position(|part| part == b"\r\n\r\n").expect("the headers of git http-backend");
    let fields = String::from_utf8(output[..end + 2].to_vec()).unwrap();
    assert!(!fields.starts_with("Status:"), "git http-backend refused {method} {path}: {fields}");
    (fields, output[end + 4..].to_vec())
}

/// The served repository: `main` with one commit; pushes are allowed.
fn served(sandbox: &Sandbox) -> PathBuf {
    let seed = sandbox.init("seed");
    sandbox.write(&seed, "a.txt", "a\n");
    sandbox.commit(&seed, "one");
    let root = sandbox.path(&["served"]);
    let bare = root.join("a.git");
    common::run(&seed, &["clone", "--quiet", "--bare", seed.to_str().unwrap(), bare.to_str().unwrap()]);
    common::run(&bare, &["config", "http.receivepack", "true"]);
    root
}

/// A repository with that remote and 60 commits the server does not have: the negotiation takes several POSTs.
fn client(sandbox: &Sandbox, name: &str, address: &str) -> PathBuf {
    let repo = sandbox.init(name);
    sandbox.write(&repo, "mine.txt", "0\n");
    sandbox.commit(&repo, "mine");
    for number in 1..60 {
        common::run(&repo, &["commit", "--quiet", "--allow-empty", "-m", &format!("mine {number}")]);
    }
    common::run(&repo, &["remote", "add", "origin", address]);
    common::run(&repo, &["branch", "topic"]);
    repo
}

const ADDRESS: &str = "SGD_CHALLENGES_ADDRESS";

#[test]
fn challenged_child() {
    let Ok(address) = std::env::var(ADDRESS) else { return };
    let sandbox = Sandbox::new("challenged_child");
    let repo = client(&sandbox, "engine", &address);
    let git = common::native(Vec::new());
    let location = git.open(&repo).unwrap();
    println!("child fetches");
    git.fetch(&location, &Cancel::new(), None).unwrap_or_else(|error| panic!("fetch: {error:#}"));
    println!("child pushes");
    git.push(&location, "topic", Some("origin"), None).unwrap_or_else(|error| panic!("push: {error:#}"));
    println!("child has {}", common::run(&repo, &["rev-parse", "refs/remotes/origin/main"]).trim());
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), &to).unwrap();
        }
    }
}

fn past_the_challenge(seen: &[Seen], what: &str) {
    let at = seen.iter().position(|request| request.challenged).unwrap_or_else(|| panic!("{what}: no challenge sent"));
    assert!(at + 1 < seen.len(), "{what}: nothing was asked after the challenge: {seen:?}");
    assert!(seen.iter().all(|request| !request.signed), "{what}: a sign-in was sent: {seen:?}");
    for service in ["git-upload-pack HTTP", "git-receive-pack HTTP"] {
        let asked = |request: &Seen| request.line.starts_with("POST ") && request.line.contains(service);
        assert!(seen.iter().any(asked), "{what}: no POST to {service}: {seen:?}");
    }
}

#[test]
fn a_challenge_in_an_answer_that_refuses_nothing_is_ignored() {
    let sandbox = Sandbox::new("challenges");
    let root = served(&sandbox);
    let bare = root.join("a.git");
    let tip = common::run(&bare, &["rev-parse", "main"]).trim().to_string();
    let unfetched = client(&sandbox, "git", "http://127.0.0.1:1/");
    let mut failed = Vec::new();
    for place in [Place::Advertisement, Place::Redirect, Place::Post] {
        let cases: [&[&str]; 9] = [
            &["X-Control: none"],
            &["WWW-Authenticate: Basic realm=\"x\""],
            &["WWW-Authenticate: Negotiate"],
            &["WWW-Authenticate: NTLM"],
            &["WWW-Authenticate: Unknown realm=\"x\""],
            &["Proxy-Authenticate: Basic realm=\"x\""],
            &["Proxy-Authenticate: Negotiate"],
            &["Proxy-Authenticate: NTLM"],
            &["WWW-Authenticate: Basic realm=\"x\"", "Proxy-Authenticate: Basic realm=\"x\""],
        ];
        for headers in cases {
            let what = format!("{place:?} {headers:?}");
            let server = Server::start(&root, place, headers);
            let folder = if place == Place::Redirect { "moved/a.git" } else { "a.git" };
            let address = format!("http://127.0.0.1:{}/{folder}", server.port);

            // a new copy each time: one that has fetched already asks for nothing
            let oracle = sandbox.path(&["oracle"]);
            let _ = std::fs::remove_dir_all(&oracle);
            copy(&unfetched, &oracle);
            common::run(&oracle, &["remote", "set-url", "origin", &address]);
            common::run(&oracle, &["fetch", "--quiet", "origin"]);
            common::run(&oracle, &["push", "--quiet", "origin", "topic"]);
            past_the_challenge(&server.take(), &format!("Git, {what}"));
            common::run(&bare, &["update-ref", "-d", "refs/heads/topic"]);

            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "challenged_child", "--nocapture"])
                .env(ADDRESS, &address)
                .output()
                .unwrap();
            let said =
                format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            // (in every case, the one that ends early too: the child ran and reached the server)
            assert!(said.contains("child fetches"), "{what}: the child did not start: {said}");
            let seen = server.take();
            assert!(!seen.is_empty(), "{what}: the child asked nothing: {said}");
            if !output.status.success() {
                failed.push(format!("{what}: {:?} after {} requests: {said}", output.status, seen.len()));
                continue;
            }
            past_the_challenge(&seen, &format!("the engine, {what}"));
            assert!(said.contains(&format!("child has {tip}")), "{what}: {said}");
            common::run(&bare, &["update-ref", "-d", "refs/heads/topic"]);
        }
    }
    assert!(failed.is_empty(), "{} cases failed:\n{}", failed.len(), failed.join("\n"));
}

/// A server that gives every request the same answer.
fn always(answer: impl Fn(&str) -> String + Send + 'static) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut stream = stream;
            while let Some((line, ..)) = read_request(&mut reader) {
                if stream.write_all(answer(&line).as_bytes()).is_err() {
                    break;
                }
            }
        }
    });
    port
}

/// Only an answer that refuses the sign-in asks for one: not a "401" or an "authentication" in the address, in a redirect's
/// target or in what the server says.
#[test]
fn a_word_of_a_refusal_in_an_address_or_a_servers_text_asks_for_no_sign_in() {
    let sandbox = Sandbox::new("words");
    let repo = sandbox.init("repo");
    sandbox.commit(&repo, "one");
    let nothing = "Content-Length: 0\r\n\r\n";
    let mut failed = Vec::new();
    for word in ["401", "authentication"] {
        // (redirected, but not to where the same thing would be asked)
        let moved = always(move |_| format!("HTTP/1.1 301 Moved\r\nLocation: /{word}/elsewhere\r\n{nothing}"));
        let elsewhere = always(move |_| format!("HTTP/1.1 301 Moved\r\nLocation: /elsewhere\r\n{nothing}"));
        let says = always(move |_| {
            let line = format!("ERR no {word} here\n");
            let body = format!("001e# service=git-upload-pack\n0000{:04x}{line}", line.len() + 4);
            let kind = "Content-Type: application/x-git-upload-pack-advertisement";
            format!("HTTP/1.1 200 OK\r\n{kind}\r\nContent-Length: {}\r\n\r\n{body}", body.len())
        });
        let kind = always(move |_| format!("HTTP/1.1 200 OK\r\nContent-Type: text/{word}\r\n{nothing}"));
        let refuses =
            always(move |_| format!("HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\n{nothing}"));
        for (what, port, path, asks) in [
            ("a redirect's target", moved, "a.git", false),
            ("the address", elsewhere, word, false),
            ("the server's text", says, "a.git", false),
            ("the kind of the answer", kind, "a.git", false),
            ("a refusal", refuses, "a.git", true),
        ] {
            let address = format!("http://127.0.0.1:{port}/{path}");
            common::run(&repo, &["config", "remote.origin.url", &address]);
            common::run(&repo, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
            let git = common::native(Vec::new());
            let location = git.open(&repo).unwrap();
            let error = git.fetch(&location, &Cancel::new(), None).unwrap_err();
            if sgd_core::needs_sign_in(&error).is_some() != asks || !(asks || format!("{error:#}").contains(word)) {
                failed.push(format!("{what} with {word}: {error:#}"));
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

// ---- what a server or a proxy does with a request, decided by the test ----------------------------------------------

enum Act {
    Serve,
    /// This answer, whole.
    Say(String),
    /// This beginning of an answer, or nothing; then the connection is closed.
    Cut(&'static str),
}

/// A request, and what was done with it.
#[derive(Debug, Clone)]
struct Asked {
    line: String,
    /// The connection's number, and the request's on that connection; both begin at 1.
    connection: usize,
    nth: usize,
    /// The sign-ins it carried: the scheme only.
    authorization: Option<String>,
    proxy_authorization: Option<String>,
    served: bool,
}

struct Acting {
    port: u16,
    asked: Arc<Mutex<Vec<Asked>>>,
}

impl Acting {
    /// `act` decides; with `close` the connection is closed after every answer, and the answer does not say so. Requests as a
    /// proxy gets them (with a whole address) are served too: it is proxy and server in one then.
    fn start(root: &Path, close: bool, act: impl Fn(&Asked) -> Act + Send + Sync + 'static) -> Acting {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (log, root, act) = (asked.clone(), root.to_path_buf(), Arc::new(act));
        std::thread::spawn(move || {
            for (number, stream) in listener.incoming().flatten().enumerate() {
                let (log, root, act) = (log.clone(), root.clone(), act.clone());
                std::thread::spawn(move || act_on(stream, &root, number + 1, close, &*act, &log));
            }
        });
        Acting { port, asked }
    }

    fn take(&self) -> Vec<Asked> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }
}

fn act_on(
    mut stream: TcpStream,
    root: &Path,
    connection: usize,
    close: bool,
    act: &(dyn Fn(&Asked) -> Act + Send + Sync),
    log: &Mutex<Vec<Asked>>,
) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut nth = 0;
    while let Some((line, fields, body)) = read_request(&mut reader) {
        nth += 1;
        let field =
            |name: &str| fields.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str());
        let scheme = |name: &str| field(name).map(|value| value.split(' ').next().unwrap().to_string());
        let mut asked = Asked {
            line: line.clone(),
            connection,
            nth,
            authorization: scheme("Authorization"),
            proxy_authorization: scheme("Proxy-Authorization"),
            served: false,
        };
        let act = act(&asked);
        asked.served = matches!(act, Act::Serve);
        log.lock().unwrap().push(asked);
        let reply = match act {
            Act::Cut(part) => {
                let _ = stream.write_all(part.as_bytes());
                return;
            }
            Act::Say(text) => text.into_bytes(),
            Act::Serve => {
                let mut words = line.split(' ');
                let (method, target) = (words.next().unwrap(), words.next().unwrap());
                let target = match target.strip_prefix("http://") {
                    Some(rest) => &rest[rest.find('/').unwrap()..],
                    None => target,
                };
                let (path, query) = target.split_once('?').unwrap_or((target, ""));
                let (fields, payload) = backend(root, method, path, query, &field, &body);
                let head = format!("HTTP/1.1 200 OK\r\n{fields}Content-Length: {}\r\n\r\n", payload.len());
                [head.into_bytes(), payload].concat()
            }
        };
        if stream.write_all(&reply).is_err() || close {
            return;
        }
    }
}

fn refusal(proxy: bool, challenges: &[&str]) -> String {
    let (status, name) =
        if proxy { ("407 Refused", "Proxy-Authenticate") } else { ("401 Refused", "WWW-Authenticate") };
    let challenges: String = challenges.iter().map(|challenge| format!("{name}: {challenge}\r\n")).collect();
    format!("HTTP/1.1 {status}\r\n{challenges}Content-Length: 0\r\n\r\n")
}

/// Serves requests with a sign-in of the kind Basic, for the proxy or for the server, and refuses the others.
fn wants_basic(proxy: bool, challenges: &'static [&'static str]) -> impl Fn(&Asked) -> Act {
    move |asked| {
        let sent = if proxy { &asked.proxy_authorization } else { &asked.authorization };
        if sent.as_deref() == Some("Basic") { Act::Serve } else { Act::Say(refusal(proxy, challenges)) }
    }
}

struct Pair {
    root: PathBuf,
    bare: PathBuf,
    tip: String,
    /// Has fetched nothing.
    unfetched: PathBuf,
    git: PathBuf,
    ours: PathBuf,
}

impl Pair {
    fn new(sandbox: &Sandbox) -> Pair {
        let root = served(sandbox);
        let bare = root.join("a.git");
        let tip = common::run(&bare, &["rev-parse", "main"]).trim().to_string();
        let unfetched = client(sandbox, "unfetched", "http://127.0.0.1:1/");
        let (git, ours) = (sandbox.path(&["git"]), sandbox.path(&["engine"]));
        Pair { root, bare, tip, unfetched, git, ours }
    }

    /// Both repositories new, with this address: of the server, or of the proxy before it.
    fn point_to(&self, port: u16, sign_in: &str, proxy: bool) {
        for repo in [&self.git, &self.ours] {
            let (address, at) = if proxy {
                ("http://git.example.test/a.git".to_string(), format!("http://{sign_in}127.0.0.1:{port}"))
            } else {
                (format!("http://{sign_in}127.0.0.1:{port}/a.git"), String::new())
            };
            // (one that has fetched already asks for nothing)
            let _ = std::fs::remove_dir_all(repo);
            copy(&self.unfetched, repo);
            common::run(repo, &["remote", "set-url", "origin", &address]);
            common::run(repo, &["config", "http.proxy", &at]);
        }
        self.forget_the_push();
    }

    fn forget_the_push(&self) {
        common::run(&self.bare, &["update-ref", "-d", "refs/heads/topic"]);
    }

    fn git(&self, arguments: &[&str]) -> Result<(), String> {
        let output = common::command().current_dir(&self.git).args(arguments).output().unwrap();
        self.forget_the_push();
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        if output.status.success() { Ok(()) } else { Err(said) }
    }

    fn fetch(&self, git: &sgd_core::Git) -> anyhow::Result<()> {
        let location = git.open(&self.ours).unwrap();
        git.fetch(&location, &Cancel::new(), None)?;
        assert_eq!(common::run(&self.ours, &["rev-parse", "refs/remotes/origin/main"]).trim(), self.tip);
        Ok(())
    }

    fn push(&self, git: &sgd_core::Git) -> anyhow::Result<()> {
        let location = git.open(&self.ours).unwrap();
        git.push(&location, "topic", Some("origin"), None)?;
        let pushed = common::run(&self.ours, &["rev-parse", "topic"]);
        assert_eq!(common::run(&self.bare, &["rev-parse", "topic"]), pushed);
        Ok(())
    }
}

// ---- the kinds of sign-in ------------------------------------------------------------------------------------------

/// libgit2 has no NTLM and no Kerberos outside Windows. A server or a proxy that asks for nothing else is refused by name:
/// a question about a Windows account, or for a password, would lead nowhere.
#[test]
fn a_windows_or_kerberos_sign_in_alone_is_refused_by_name() {
    let sandbox = Sandbox::new("windows_only");
    let pair = Pair::new(&sandbox);
    let mut failed = Vec::new();
    for proxy in [false, true] {
        for challenges in [&["Negotiate"][..], &["NTLM"], &["Negotiate", "NTLM"], &["NTLM", "Digest realm=\"x\""]] {
            for sign_in in ["", "ann:typed@"] {
                let what = format!("{challenges:?}, proxy: {proxy}, sign-in {sign_in:?}");
                let server = Acting::start(&pair.root, false, wants_basic(proxy, challenges));
                pair.point_to(server.port, sign_in, proxy);
                let git = common::native(Vec::new());
                git.approve_windows_sign_in(&format!("http://127.0.0.1:{}", server.port));
                let error = pair.fetch(&git).unwrap_err();
                let asked = server.take();
                assert!(!asked.is_empty(), "{what}: nothing was asked");
                let sent = |one: &Asked| one.authorization.is_some() || one.proxy_authorization.is_some();
                assert!(!asked.iter().any(sent), "{what}: a sign-in was sent: {asked:?}");
                let said = format!("{error:#}");
                let named = said.contains("Windows or Kerberos sign-in") && said.contains("The proxy") == proxy;
                if sgd_core::needs_sign_in(&error).is_some() || !named || said.contains("typed") {
                    failed.push(format!("{what}: {said}"));
                }
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

const DIGEST: &str = "Digest realm=\"x, Basic y\", qop=\"auth\", algorithm=MD5, nonce=\"1234\"";

/// A comma in quotes, one between parameters, and a parameter with blanks around its "=". (No kind that Git has stands in the quotes:
/// Git would take it for an offer.)
const IN_ONE_LINE: &str = "Unknown realm=\"a, b\", odd = \"c\", Basic realm=\"x\"";

/// One saved sign-in for the server of the address, and whether anybody tried to change it.
#[derive(Debug)]
struct Kept {
    service: String,
    changed: AtomicBool,
}

impl CredentialStore for Kept {
    fn find(&self, service: &str) -> Result<Option<StoredCredential>, String> {
        let kept = || StoredCredential { username: "ann".to_string(), secret: "saved".to_string() };
        Ok((service == self.service).then(kept))
    }

    fn names(&self, prefix: &str) -> Result<Vec<(String, String)>, String> {
        let name = || (self.service.clone(), "ann".to_string());
        Ok(self.service.starts_with(prefix).then(name).into_iter().collect())
    }

    fn read(&self, service: &str, username: &str) -> Result<Option<StoredCredential>, String> {
        Ok(self.find(service)?.filter(|kept| kept.username == username))
    }

    fn writable(&self) -> bool {
        true
    }

    fn save(&self, _: &str, _: &StoredCredential) -> Result<(), String> {
        self.changed.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn erase(&self, _: &str, _: &str) -> Result<(), String> {
        self.changed.store(true, Ordering::SeqCst);
        Ok(())
    }
}

/// The same for Digest, which Git has: a question for a password would lead nowhere, as none is sent that way. For the list and for
/// the request after it, for a fetch, a clone and a push. A saved sign-in is not sent and stays: it is used as soon as the server
/// takes Basic.
#[test]
fn a_digest_sign_in_alone_is_refused_by_name() {
    let sandbox = Sandbox::new("digest_only");
    let pair = Pair::new(&sandbox);
    let mut failed = Vec::new();
    let sent = |one: &Asked| one.authorization.clone().or(one.proxy_authorization.clone());
    for proxy in [false, true] {
        for challenges in [&[DIGEST][..], &[DIGEST, "Unknown realm=\"x\""], &["Unknown realm=\"x\"", DIGEST]] {
            for (sign_in, is_late) in [("", false), ("ann:typed@", false), ("", true)] {
                let what = format!("{challenges:?}, proxy: {proxy}, sign-in {sign_in:?}, at the second: {is_late}");
                let takes_basic = Arc::new(AtomicBool::new(false));
                let (then, digest) = (takes_basic.clone(), wants_basic(proxy, challenges));
                let basic = wants_basic(proxy, &["Basic realm=\"x\""]);
                let server = Acting::start(&pair.root, false, move |asked| {
                    if then.load(Ordering::SeqCst) {
                        basic(asked)
                    } else if is_late && asked.line.starts_with("GET ") {
                        Act::Serve
                    } else {
                        digest(asked)
                    }
                });
                pair.point_to(server.port, sign_in, proxy);
                if !sign_in.is_empty() {
                    let _ = pair.git(&["fetch", "--quiet", "origin"]);
                    let kinds: Vec<_> = server.take().iter().filter_map(sent).collect();
                    assert!(!kinds.is_empty() && kinds.iter().all(|kind| kind == "Digest"), "Git, {what}: {kinds:?}");
                }
                let service = format!("http://127.0.0.1:{}", server.port);
                let store = Arc::new(Kept { service, changed: AtomicBool::new(false) });
                let git = common::native(Vec::new());
                git.set_credential_store(store.clone());
                let address = common::run(&pair.ours, &["remote", "get-url", "origin"]);
                let clone = || {
                    let to = sandbox.path(&["clone"]);
                    let _ = std::fs::remove_dir_all(&to);
                    let plain = format!("http://127.0.0.1:{}/a.git", server.port);
                    let cloned = git.clone_repository(&plain, &to, &Cancel::new(), None);
                    assert!(cloned.is_ok() == to.exists(), "{what}: {cloned:?}");
                    cloned.map(|_| ())
                };
                let all: [(&str, &dyn Fn() -> anyhow::Result<()>); 3] =
                    [("fetch", &|| pair.fetch(&git)), ("push", &|| pair.push(&git)), ("clone", &clone)];
                // (a clone reads no setting of the repository, so it has no proxy here)
                let all = &all[..if proxy { 2 } else { 3 }];
                for (name, run) in all {
                    let error = run().expect_err(&format!("{name}, {what}"));
                    let asked = server.take();
                    assert!(!asked.is_empty(), "{name}, {what}: nothing was asked");
                    assert!(
                        asked.iter().all(|one| sent(one).is_none()),
                        "{name}, {what}: a sign-in was sent: {asked:?}"
                    );
                    assert!(
                        is_late == asked.iter().any(|one| one.line.starts_with("POST ")),
                        "{name}, {what}: {asked:?}"
                    );
                    let said = format!("{error:#}");
                    let named = said.contains("sign-in with Digest") && said.contains("The proxy") == proxy;
                    let is_open = sgd_core::needs_sign_in(&error).is_some() || sgd_core::push_unsure(&error).is_some();
                    if is_open || !named || said.contains("typed") || said.contains("saved") {
                        failed.push(format!("{name}, {what}: {said}"));
                    }
                }
                if proxy && !is_late {
                    // (an https address: the proxy is asked for a tunnel)
                    common::run(&pair.ours, &["remote", "set-url", "origin", "https://git.example.test/a.git"]);
                    let said = format!("{:#}", pair.fetch(&git).unwrap_err());
                    let asked = server.take();
                    assert!(
                        asked.iter().all(|one| one.line.starts_with("CONNECT ") && sent(one).is_none()),
                        "{asked:?}"
                    );
                    if asked.is_empty() || !said.contains("The proxy asks for a sign-in with Digest") {
                        failed.push(format!("a tunnel, {what}: {said}"));
                    }
                    common::run(&pair.ours, &["remote", "set-url", "origin", address.trim()]);
                }
                takes_basic.store(true, Ordering::SeqCst);
                if !(proxy && sign_in.is_empty()) {
                    for (name, run) in all {
                        run().unwrap_or_else(|error| panic!("{name} with Basic, {what}: {error:#}"));
                    }
                    assert!(server.take().iter().filter_map(sent).any(|kind| kind == "Basic"), "{what}");
                }
                assert!(!store.changed.load(Ordering::SeqCst), "{what}: the saved sign-in was touched");
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// What a line of a server offers. Only the name at the beginning of a kind counts: nothing in quotes, no parameter, and no name that
/// only begins like one. What can't be read is no kind. Of more than 64 kinds the first 64 count, in one line or in many, and the
/// answer is still a question for a sign-in.
#[test]
fn a_line_offers_what_it_names_and_nothing_else() {
    let many = |count: usize| format!("{}Basic realm=\"x\"", "Unknown realm=\"x\", ".repeat(count));
    let commas = format!("Digest realm=\"x\"{}Basic realm=\"x\"", ",".repeat(20_000));
    let (digest, basic, nothing) = ("Digest", "Basic", "");
    let lines = [
        ("Digest realm=\"x, Basic realm=y, z\"", digest),
        ("Digest realm=\"x, Basic \\\", Basic y\"", digest),
        ("Digest realm=\"x\\\\\", Basic realm=\"y\"", basic),
        ("Digest realm=\"x, Basic realm=y", digest),
        ("Digest realm=\"x, Basic realm=\"y\"", digest),
        ("Digest realm=\"x\\", digest),
        ("Digest realm=\"x\", Basic realm=\"y", basic),
        ("Digest realm=\"x\", ,, \t,Basic realm=\"y\"", basic),
        (", ,Basic realm=\"x\"", basic),
        (", ,", nothing),
        ("\"Basic realm=x", nothing),
        ("Negotiate abc==, Basic realm=\"x\"", basic),
        ("Negotiate abc==,Digest realm = \"x\" , nonce\t= \"y\",Basic", basic),
        ("Digest realm=\"x\", Basic=\"y\"", digest),
        ("Digest realm=\"x\", Basic = y, charset = Basic", digest),
        ("Digest realm=\"x\", BasicX realm=\"y\"", digest),
        ("Digest realm=\"x\", Basic-X", digest),
        ("BasicX realm=\"x\"", nothing),
        ("DigestX realm=\"x\"", nothing),
        ("digest realm=\"x\", basic realm=\"y\"", basic),
        (&many(63), basic),
        (&many(64), nothing),
        (&format!("Basic realm=\"x\", {}", many(200)), basic),
        (&format!("Digest realm=\"x\", {}", many(200)), digest),
        (&commas, basic),
    ];
    // (a line for each)
    let lines = lines.map(|(line, offers)| (vec![line], offers));
    let unknown = |count: usize| vec!["Unknown realm=\"x\""; count];
    let lines = lines.into_iter().chain([
        ([unknown(63), vec!["Basic realm=\"x\""]].concat(), basic),
        ([unknown(64), vec!["Basic realm=\"x\""]].concat(), nothing),
        ([vec!["Basic realm=\"x\""], unknown(200)].concat(), basic),
        ([vec!["Digest realm=\"x\""], unknown(200), vec!["Basic realm=\"x\""]].concat(), digest),
    ]);
    let lines: Vec<(Vec<&str>, &str)> = lines.collect();
    let sandbox = Sandbox::new("lines");
    let pair = Pair::new(&sandbox);
    let mut failed = Vec::new();
    for proxy in [false, true] {
        for (line, offers) in &lines {
            let what = format!("{:.60}, {} lines, proxy: {proxy}", line[0], line.len());
            let text = refusal(proxy, line);
            let server = Acting::start(&pair.root, false, move |asked| {
                let sent = if proxy { &asked.proxy_authorization } else { &asked.authorization };
                if sent.is_some() { Act::Serve } else { Act::Say(text.clone()) }
            });
            pair.point_to(server.port, "ann:typed@", proxy);
            let done = pair.fetch(&common::native(Vec::new()));
            let kinds: Vec<_> =
                server.take().into_iter().filter_map(|one| one.authorization.or(one.proxy_authorization)).collect();
            let said = done.as_ref().err().map(|error| format!("{error:#}")).unwrap_or_default();
            // (what no kind is known of: the refusal itself is not lost)
            let is_told = match &done {
                Err(error) if !proxy => sgd_core::needs_sign_in(error).is_some(),
                _ => said.contains("the proxy asks for a kind of sign-in") && said.contains("HTTP 407"),
            };
            let is_right = match *offers {
                "Basic" => done.is_ok() && !kinds.is_empty() && kinds.iter().all(|kind| kind == "Basic"),
                "Digest" => kinds.is_empty() && said.contains("sign-in with Digest"),
                _ => kinds.is_empty() && is_told && !said.contains("Digest"),
            };
            if !is_right {
                failed.push(format!("{what}: {kinds:?}, {said}"));
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// Basic beside the others is what is used, in whichever order they come, each in a line of its own or all in one, and the
/// question is for a name and a password.
#[test]
fn basic_beside_a_windows_sign_in_is_used() {
    let sandbox = Sandbox::new("windows_beside");
    let pair = Pair::new(&sandbox);
    let mut failed = Vec::new();
    for proxy in [false, true] {
        for challenges in [
            &["Basic realm=\"x\"", "Negotiate", "NTLM"][..],
            &["Negotiate", "NTLM", "Basic realm=\"x\""],
            &["NTLM", "Basic realm=\"x\""],
            &["Negotiate", "Basic realm=\"x\""],
            &[DIGEST, "Basic realm=\"x\""],
            &["Basic realm=\"x\"", DIGEST],
            &["Digest realm=\"x, Basic y\", nonce=\"1234\", Basic realm=\"x\""],
            &["Basic realm=\"x\", Digest realm=\"x\", nonce=\"1234\""],
            &["Negotiate, Basic realm=\"x\""],
            &["NTLM , Negotiate,Basic realm=\"x\""],
            &[IN_ONE_LINE],
        ] {
            let what = format!("{challenges:?}, proxy: {proxy}");
            let server = Acting::start(&pair.root, false, wants_basic(proxy, challenges));
            pair.point_to(server.port, "ann:typed@", proxy);
            // (Git has the other kinds, too, and takes the strongest, which this server does not)
            if challenges == [IN_ONE_LINE] {
                pair.git(&["fetch", "--quiet", "origin"]).unwrap_or_else(|said| panic!("Git, {what}: {said}"));
                server.take();
            }
            let git = common::native(Vec::new());
            if let Err(error) = pair.fetch(&git).and_then(|()| pair.push(&git)) {
                failed.push(format!("{what}: {error:#}"));
            }
            let sent = |one: &Asked| one.authorization.clone().or(one.proxy_authorization.clone());
            let kinds: Vec<String> = server.take().iter().filter_map(sent).collect();
            assert!(kinds.iter().all(|kind| kind == "Basic"), "{what}: {kinds:?}");

            pair.point_to(server.port, "", proxy);
            let error = pair.fetch(&git).unwrap_err();
            // (the address is what the dialog warns by: a password over http can be read, where Git's Digest sends none)
            assert!(
                proxy || sgd_core::needs_sign_in(&error).is_some_and(|needed| needed.url.starts_with("http://127."))
            );
            let needed = sgd_core::needs_sign_in(&error).map(|needed| (needed.reason, needed.password_allowed));
            let expected = (!proxy).then_some((sgd_core::SignInReason::NothingStored, true));
            if needed != expected {
                failed.push(format!("{what}, no sign-in: {error:#}"));
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

// ---- a connection that was kept open, and then was not --------------------------------------------------------------

/// The answers of `act`, for each of: an open server, one that wants a sign-in, a proxy that wants one.
const SIDES: [(&str, bool); 3] = [("", false), ("ann:typed@", false), ("ann:typed@", true)];

/// The server or proxy closes the connection and does not say so: after each answer, or when the next request has arrived.
/// Nothing of an answer came, so Git (libcurl) asks again on a new connection. So does the engine, but with a push it looks
/// first. A push may go out on the connection its list has just come on (native_push_connection), and when that one is closed as
/// the push arrives, nobody can know whether the server took it. Git sends the push again there. The engine reads the server's
/// list on a new connection, and nothing has changed there, so the same push goes once more, on a connection of its own. On
/// Windows, where WinHTTP does not say which connection a request went on, the push is sent once and the person is told that it
/// may have arrived: a known difference from Git.
#[test]
fn a_connection_closed_without_a_word_is_opened_again_as_in_git() {
    let sandbox = Sandbox::new("closed");
    let pair = Pair::new(&sandbox);
    let mut failed = Vec::new();
    for (sign_in, proxy) in SIDES {
        for at_once in [true, false] {
            let what = format!("sign-in {sign_in:?}, proxy: {proxy}, closed at once: {at_once}");
            let signed = wants_basic(proxy, &["Basic realm=\"x\""]);
            let server = Acting::start(&pair.root, at_once, move |asked| {
                if asked.nth > 1 {
                    Act::Cut("")
                } else if sign_in.is_empty() {
                    Act::Serve
                } else {
                    signed(asked)
                }
            });
            pair.point_to(server.port, sign_in, proxy);
            pair.git(&["fetch", "--quiet", "origin"]).unwrap_or_else(|error| panic!("Git, {what}: {error}"));
            pair.git(&["push", "--quiet", "origin", "topic"]).unwrap_or_else(|error| panic!("Git, {what}: {error}"));
            let theirs = server.take();
            let is_push = |asked: &&Asked| asked.line.starts_with("POST ") && asked.line.contains("git-receive-pack");
            if !at_once {
                assert_eq!(theirs.iter().filter(is_push).count(), 2, "{what}: Git repeats a push: {theirs:?}");
            }
            // (without this the case would show nothing; closed at once, it depends on who is first)
            assert!(at_once || theirs.iter().any(|asked| asked.nth > 1), "{what}: Git kept no connection: {theirs:?}");

            let git = common::native(Vec::new());
            let pushed = match pair.fetch(&git).map(|()| pair.push(&git)) {
                Ok(pushed) => pushed,
                Err(error) => {
                    failed.push(format!("{what}: {error:#}: {:?}", server.take()));
                    continue;
                }
            };
            let asked = server.take();
            assert!(at_once || asked.iter().any(|asked| asked.nth > 1), "{what}: no connection was kept: {asked:?}");
            let pushes: Vec<&Asked> = asked.iter().filter(is_push).collect();
            // (closed at once, the end can come too late to be seen, and the push does not arrive at all)
            let kept = |push: &Asked| asked.iter().any(|o| o.connection == push.connection && o.nth < push.nth);
            // (between the two the list came once more, on a connection that is not the first push's)
            let looked = |first: &Asked| {
                let after =
                    asked.iter().skip_while(|one| !std::ptr::eq(*one, first)).skip(1).take_while(|one| !is_push(one));
                after.filter(|one| one.served && one.connection != first.connection).count() == 1
            };
            let is_windows = cfg!(windows);
            let right = match (&pushed, &pushes[..]) {
                (Ok(()), [push]) => push.served,
                (Ok(()), [first, again]) => {
                    !is_windows && !first.served && kept(first) && looked(first) && again.served && !kept(again)
                }
                (Err(error), [push]) => {
                    is_windows && !push.served && kept(push) && sgd_core::push_unsure(error).is_some()
                }
                (Err(_), []) => at_once,
                _ => false,
            };
            if !right {
                failed.push(format!("{what}: {pushed:?}: {asked:?}"));
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// Where a second try could not help, or is not known to be safe, there is none: a new connection that is closed, and an answer
/// that had begun.
#[test]
fn a_request_is_not_repeated_on_a_new_connection_or_after_a_part_of_the_answer() {
    let sandbox = Sandbox::new("not_repeated");
    let pair = Pair::new(&sandbox);
    for (sign_in, proxy) in SIDES {
        for part in ["", "HTTP/1.1 2", "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n001e#"] {
            for fresh in [true, false] {
                let what = format!("sign-in {sign_in:?}, proxy: {proxy}, sent {part:?}, on a new connection: {fresh}");
                if (part.is_empty() && !fresh) || (sign_in.is_empty() && !fresh) {
                    continue;
                }
                let signed = wants_basic(proxy, &["Basic realm=\"x\""]);
                let cut = Arc::new(Mutex::new(false));
                let once = cut.clone();
                let server = Acting::start(&pair.root, false, move |asked| {
                    if *once.lock().unwrap() {
                        return Act::Cut("");
                    }
                    if fresh || asked.nth > 1 {
                        *once.lock().unwrap() = true;
                        return Act::Cut(part);
                    }
                    signed(asked)
                });
                pair.point_to(server.port, sign_in, proxy);
                pair.git(&["fetch", "--quiet", "origin"]).expect_err(&what);
                let theirs = server.take().len();
                *cut.lock().unwrap() = false;
                pair.fetch(&common::native(Vec::new())).expect_err(&what);
                let ours = server.take();
                assert_eq!(ours.len(), if fresh { 1 } else { 2 }, "{what}: {ours:?}");
                // (curl does not count a status line that is not whole, and asks again)
                if fresh || part != "HTTP/1.1 2" {
                    assert_eq!(ours.len(), theirs, "{what}: Git asked {theirs} times: {ours:?}");
                }
            }
        }
    }
}
