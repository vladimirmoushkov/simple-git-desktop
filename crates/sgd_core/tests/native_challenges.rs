//! A server (or something on the way) that puts an authentication challenge in an answer that refuses nothing: beside the
//! `200` of the advertisement, in a redirect, or beside the answer to a POST. Git ignores it. libgit2's own HTTP client went
//! to answer it in the next request, found that it has no sign-in, and read through a null pointer: the server ended the app
//! (signal 11).
//!
//! The engine runs in a child process. The server is in this one, so what proves that the child came past the challenge is what
//! the server saw: requests after the answer that carried it. Git does the same against the same server.
//!
//! Not on Windows: WinHTTP reads the challenges there, and MinGit has no `git http-backend` to serve with.
#![cfg(unix)]

mod common;

use common::Sandbox;
use sgd_core::Cancel;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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
