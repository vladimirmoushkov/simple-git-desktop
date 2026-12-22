//! Which proxy the built-in engine uses, with Git 2.56.1 (libcurl) as the oracle. A proxy setting that cannot be used must
//! never end in a direct connection: the address, and perhaps a sign-in, would go to a network the person meant to avoid.
//!
//! Two small servers on 127.0.0.1 count the connections they get, and both would answer: one is the remote (an empty
//! repository), one stands for the proxy. Every case says where Git's fetch goes and where the engine's goes, so a fetch
//! that passes the proxy by is seen at the remote. The differences from Git are the cases written with `ours`.
//!
//! libgit2's own HTTP client, outside Windows, uses a proxy for https addresses only. Until that is repaired an http address
//! with a proxy is refused there: a case that says "to the proxy" then means "refused" for the engine. The cases about the
//! settings run for http and again for https, where the proxy is asked to connect.
//!
//! WinHTTP never uses a proxy for a loopback address, so on Windows the cases that end at the proxy are left out: the
//! refusals and the direct connections are checked there, the use of a proxy is in `native_transport.rs`.

mod common;

use common::Sandbox;
use sgd_core::{Cancel, Git, network_refused};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A server on 127.0.0.1 that remembers who connected and answers every request as an empty repository would.
struct Recorder {
    port: u16,
    /// The callers' ports, in the order they were accepted.
    callers: Arc<Mutex<Vec<u16>>>,
    own: Mutex<usize>,
}

impl Recorder {
    fn start() -> Recorder {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let callers = Arc::new(Mutex::new(Vec::new()));
        let seen = callers.clone();
        std::thread::spawn(move || {
            while let Ok((stream, from)) = listener.accept() {
                seen.lock().unwrap().push(from.port());
                std::thread::spawn(move || answer(stream));
            }
        });
        Recorder { port, callers, own: Mutex::new(0) }
    }

    /// The connections so far. One of our own closes the row: connections are accepted in order, so once it is on the
    /// list, every earlier one is too.
    fn connections(&self) -> usize {
        let last = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let from = last.local_addr().unwrap().port();
        let mut own = self.own.lock().unwrap();
        loop {
            let callers = self.callers.lock().unwrap();
            // (a port can come back: ours is the last one)
            if callers.last() == Some(&from) {
                *own += 1;
                return callers.len() - *own;
            }
            drop(callers);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn answer(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut request = Vec::new();
    let mut buffer = [0u8; 4096];
    while !request.windows(4).any(|end| end == b"\r\n\r\n") {
        match stream.read(&mut buffer) {
            Ok(count) if count > 0 => request.extend_from_slice(&buffer[..count]),
            _ => return,
        }
        // a TLS or SOCKS greeting is not a request
        if !request[0].is_ascii_uppercase() {
            return;
        }
    }
    let text = String::from_utf8_lossy(&request).into_owned();
    let service = if text.contains("service=git-receive-pack") { "git-receive-pack" } else { "git-upload-pack" };
    let (status, body) = if text.contains("/info/refs?service=") {
        let packet = |line: &str| format!("{:04x}{line}", line.len() + 4);
        let nothing = "0".repeat(40);
        let capabilities = format!("{nothing} capabilities^{{}}\0agent=test\n");
        ("200 OK", format!("{}0000{}0000", packet(&format!("# service={service}\n")), packet(&capabilities)))
    } else {
        ("404 Not Found", String::new())
    };
    let _ = stream.write_all(
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/x-{service}-advertisement\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Went {
    ToTheRemote,
    ToTheProxy,
    Nowhere,
}
use Went::{Nowhere, ToTheProxy, ToTheRemote};

struct Bench {
    sandbox: Sandbox,
    remote: Recorder,
    proxy: Recorder,
    repo: PathBuf,
    plain: Vec<u8>,
}

impl Bench {
    fn new(name: &str) -> Bench {
        let sandbox = Sandbox::new(name);
        // The engine reads the process's variables after its own, and a test must not change them.
        for name in PROXY_VARIABLES {
            assert!(std::env::var_os(name).is_none(), "run this test without {name}: it decides the result");
        }
        let repo = sandbox.init("repo");
        sandbox.write(&repo, "a.txt", "a\n");
        sandbox.commit(&repo, "one");
        let plain = std::fs::read(repo.join(".git").join("config")).unwrap();
        Bench { sandbox, remote: Recorder::start(), proxy: Recorder::start(), repo, plain }
    }

    /// `{P}` is the proxy's port and `{R}` the remote's.
    fn fill(&self, text: &str) -> String {
        text.replace("{P}", &self.proxy.port.to_string()).replace("{R}", &self.remote.port.to_string())
    }

    fn configure(&self, url: &str, settings: &[u8]) {
        let mut text = self.plain.clone();
        text.extend_from_slice(
            format!("[remote \"origin\"]\n\turl = {}\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n", self.fill(url))
                .as_bytes(),
        );
        // (the settings may hold bytes that are not UTF-8: only the ports are replaced)
        let mut rest = settings;
        while let Some(at) = rest.windows(3).position(|part| part == b"{P}" || part == b"{R}") {
            text.extend_from_slice(&rest[..at]);
            let port = if rest[at + 1] == b'P' { self.proxy.port } else { self.remote.port };
            text.extend_from_slice(port.to_string().as_bytes());
            rest = &rest[at + 3..];
        }
        text.extend_from_slice(rest);
        std::fs::write(self.repo.join(".git").join("config"), text).unwrap();
    }

    fn went<T>(&self, what: impl FnOnce() -> T) -> (Went, T) {
        let (remote, proxy) = (self.remote.connections(), self.proxy.connections());
        let value = what();
        let (remote, proxy) = (self.remote.connections() - remote, self.proxy.connections() - proxy);
        let went = match (remote, proxy) {
            (0, 0) => Nowhere,
            (_, 0) => ToTheRemote,
            (0, _) => ToTheProxy,
            _ => panic!("both were contacted: the remote {remote} times, the proxy {proxy} times"),
        };
        (went, value)
    }

    fn git(&self, variables: &[(&str, &str)]) -> (Went, String) {
        self.went(|| {
            let mut command = common::command();
            command.current_dir(&self.repo).args(["fetch", "origin"]).env("GIT_TERMINAL_PROMPT", "0");
            for (name, value) in variables {
                command.env(name, self.fill(value));
            }
            let output = command.output().expect("run Git");
            String::from_utf8_lossy(&output.stderr).into_owned()
        })
    }

    fn engine(&self, variables: &[(&str, &str)]) -> Git {
        common::native(variables.iter().map(|(name, value)| (name.to_string(), self.fill(value))))
    }

    /// The fetch of Git and of the engine; what the engine said when it failed.
    fn fetch(&self, case: &Case) -> Option<anyhow::Error> {
        self.configure(case.url, case.settings);
        let (gits, said) = self.git(case.variables);
        assert_eq!(gits, case.git, "{}: where Git went ({said})", case.show());
        let git = self.engine(case.variables);
        let location = git.open(&self.repo).unwrap();
        let (ours, outcome) = self.went(|| git.fetch(&location, &Cancel::new(), None));
        assert_eq!(ours, case.ours, "{}: where the engine went ({outcome:?})", case.show());
        assert_eq!(git.processes_started(), 0);
        outcome.err()
    }
}

const PROXY_VARIABLES: [&str; 9] = [
    "http_proxy",
    "HTTP_PROXY",
    "https_proxy",
    "HTTPS_PROXY",
    "all_proxy",
    "ALL_PROXY",
    "no_proxy",
    "NO_PROXY",
    "GIT_PROXY_COMMAND",
];

struct Case {
    url: &'static str,
    settings: &'static [u8],
    variables: &'static [(&'static str, &'static str)],
    git: Went,
    ours: Went,
}

const REMOTE: &str = "http://127.0.0.1:{R}/a.git";

impl Case {
    const fn settings(settings: &'static [u8], both: Went) -> Case {
        Case { url: REMOTE, settings, variables: &[], git: both, ours: both }
    }

    const fn variables(variables: &'static [(&'static str, &'static str)], both: Went) -> Case {
        Case { url: REMOTE, settings: b"", variables, git: both, ours: both }
    }

    const fn at(mut self, url: &'static str) -> Case {
        self.url = url;
        self
    }

    const fn with(mut self, variables: &'static [(&'static str, &'static str)]) -> Case {
        self.variables = variables;
        self
    }

    /// A declared difference: where the engine goes instead.
    const fn ours(mut self, went: Went) -> Case {
        self.ours = went;
        self
    }

    /// The same case with http and https changed over, in the remote's address and in the patterns.
    fn swapped(&self) -> (String, Vec<u8>) {
        let other = |text: &str, before: &str| {
            let (http, https) = (format!("{before}http://"), format!("{before}https://"));
            if text.contains(&https) { text.replace(&https, &http) } else { text.replace(&http, &https) }
        };
        let mut settings = Vec::new();
        for line in self.settings.split_inclusive(|byte| *byte == b'\n') {
            match std::str::from_utf8(line) {
                Ok(text) if text.starts_with("[http \"") => {
                    let text = text.replace("HTTP://", "http://");
                    settings.extend_from_slice(other(&text, "[http \"").as_bytes());
                }
                _ => settings.extend_from_slice(line),
            }
        }
        (other(self.url, ""), settings)
    }

    fn show(&self) -> String {
        format!("{} {:?} {:?}", self.url, self.settings.escape_ascii().to_string(), self.variables)
    }
}

/// Runs the cases and gives the engine's refusals: a fetch that went nowhere was refused by the name of a setting.
fn check(bench: &Bench, cases: &[Case]) -> Vec<(String, String)> {
    let mut refusals = Vec::new();
    for case in cases {
        run_case(bench, case, &mut refusals);
        // (`http_proxy` and its like are for one scheme, and `git://` has no other)
        if case.url.starts_with("http") && case.variables.iter().all(|(name, _)| name.eq_ignore_ascii_case("no_proxy"))
        {
            let (url, settings) = case.swapped();
            let case = Case { url: url.leak(), settings: settings.leak(), ..*case };
            run_case(bench, &case, &mut Vec::new());
        }
    }
    refusals
}

fn run_case(bench: &Bench, case: &Case, refusals: &mut Vec<(String, String)>) {
    if cfg!(windows) && (case.git == ToTheProxy || case.ours == ToTheProxy) {
        return;
    }
    // to be lifted with the patch of libgit2's client
    let http_behind_a_proxy = case.ours == ToTheProxy && case.url.starts_with("http://");
    let case = Case { ours: if http_behind_a_proxy { Nowhere } else { case.ours }, ..*case };
    let error = bench.fetch(&case);
    if case.ours == Nowhere {
        let error = error.unwrap_or_else(|| panic!("{}: nothing was sent and nothing was said", case.show()));
        let refusal = network_refused(&error).unwrap_or_else(|| panic!("{}: not a refusal: {error:#}", case.show()));
        assert_eq!(refusal.message.contains("only for https"), http_behind_a_proxy, "{}: {refusal}", case.show());
        if !http_behind_a_proxy {
            refusals.push((refusal.setting.clone(), refusal.message.clone()));
        }
    }
}

#[test]
fn a_proxy_value_that_cannot_be_used_never_ends_in_a_direct_connection() {
    let bench = Bench::new("proxy_values");
    let refusals = check(
        &bench,
        &[
            // the controls: the servers are reached, and the proxy is used
            Case::settings(b"", ToTheRemote),
            Case::settings(b"[http]\nproxy = http://127.0.0.1:{P}\n", ToTheProxy),
            Case::settings(b"[http]\nproxy = 127.0.0.1:{P}\n", ToTheProxy),
            Case::settings(b"[http]\nproxy = http://127.0.0.1:{P}/\n", ToTheProxy),
            Case::settings(b"[http]\nproxy = http://127.0.0.%31:{P}\n", ToTheProxy),
            Case::settings(b"[http]\nproxy = http://ann:pw@127.0.0.1:{P}\n", ToTheProxy),
            Case::settings(b"[http]\nproxy = \"\"\n", ToTheRemote),
            // what Git refuses, or cannot reach
            Case::settings(b"[http]\nproxy = \"   \"\n", Nowhere),
            Case::settings(b"[http]\nproxy = ftp://127.0.0.1:{P}\n", Nowhere),
            Case::settings(b"[http]\nproxy = \"http:127.0.0.1:{P}\"\n", Nowhere),
            Case::settings(b"[http]\nproxy = http=127.0.0.1:{P}\n", Nowhere),
            Case::settings(b"[http]\nproxy = \"http=127.0.0.1:{P};https=127.0.0.1:{P}\"\n", Nowhere),
            Case::settings(b"[http]\nproxy = http://a=b:{P}\n", Nowhere),
            Case::settings(b"[http]\nproxy = \"http://a b:{P}\"\n", Nowhere),
            Case::settings(b"[http]\nproxy = \"http://a;b:{P}\"\n", Nowhere),
            Case::settings(b"[http]\nproxy = http://127.0.0.1:99999\n", Nowhere),
            Case::settings(b"[http]\nproxy = http://127.0.0.1:x\n", Nowhere),
            Case::settings(b"[http]\nproxy = \"http://127.0.0.1:\"\n", Nowhere),
            Case::settings(b"[http]\nproxy = http://[::1\n", Nowhere),
            Case::settings(b"[http]\nproxy = :{P}\n", Nowhere),
            Case::settings(b"[http]\nproxy = http://127.0.0.1%00:{P}\n", Nowhere),
            Case::settings(b"[http]\nproxy = http://127.0.0.1:{P}/path\n", Nowhere),
            Case::settings(b"[http]\nproxy = http://a@b@127.0.0.1:{P}\n", Nowhere),
            Case::settings(b"[http]\nproxy = http://pr\xf6xy.invalid:1\n", Nowhere),
            Case::settings(b"[http]\nproxy\n", Nowhere),
            // declared differences: Git speaks SOCKS, and takes an address without a host for no proxy at all
            Case::settings(b"[http]\nproxy = socks5://127.0.0.1:{P}\n", ToTheProxy).ours(Nowhere),
            Case::settings(b"[http]\nproxy = socks5h://127.0.0.1:{P}\n", ToTheProxy).ours(Nowhere),
            Case::settings(b"[http]\nproxy = http://\n", ToTheRemote).ours(Nowhere),
        ],
    );
    for (setting, message) in &refusals {
        assert_eq!(setting, "http.proxy", "{message}");
        assert!(message.contains("http.proxy"), "{message}");
    }
}

#[cfg(not(windows))]
#[test]
fn a_proxy_that_speaks_tls_is_greeted_with_tls() {
    let bench = Bench::new("proxy_tls");
    check(&bench, &[Case::settings(b"[http]\nproxy = https://127.0.0.1:{P}\n", ToTheProxy)]);
}

#[test]
fn the_proxy_of_the_remote_goes_before_the_others() {
    let bench = Bench::new("proxy_remote");
    let refusals = check(
        &bench,
        &[
            Case::settings(b"[remote \"origin\"]\nproxy = 127.0.0.1:{P}\n[http]\nproxy = 127.0.0.1:1\n", ToTheProxy),
            Case::settings(b"[remote \"origin\"]\nproxy = \"\"\n[http]\nproxy = 127.0.0.1:{P}\n", ToTheRemote),
            // an unusable http.proxy does not matter behind it
            Case::settings(b"[remote \"origin\"]\nproxy = 127.0.0.1:{P}\n[http]\nproxy = ftp://x\n", ToTheProxy),
            Case::settings(b"[remote \"origin\"]\nproxy = 127.0.0.1:1\nproxy = 127.0.0.1:{P}\n", ToTheProxy),
            // unreadable: neither http.proxy nor the remote itself instead
            Case::settings(b"[remote \"origin\"]\nproxy = http://pr\xf6xy.invalid:1\n", Nowhere),
            Case::settings(
                b"[remote \"origin\"]\nproxy = http://pr\xf6xy.invalid:1\n[http]\nproxy = 127.0.0.1:{P}\n",
                Nowhere,
            ),
            Case::settings(b"[remote \"origin\"]\nproxy = \"  \"\n", Nowhere),
            Case::settings(b"[remote \"origin\"]\nproxy = foo://127.0.0.1:{P}\n", Nowhere),
        ],
    );
    assert_eq!(refusals.len(), 4);
    for (setting, message) in &refusals {
        assert_eq!(setting, "remote.origin.proxy", "{message}");
    }
}

#[test]
fn a_proxy_for_an_address_is_the_one_git_picks() {
    let bench = Bench::new("proxy_urls");
    let refusals = check(
        &bench,
        &[
            Case::settings(b"[http \"http://127.0.0.1:{R}\"]\nproxy = 127.0.0.1:{P}\n", ToTheProxy),
            Case::settings(b"[http \"HTTP://127.0.0.1:0{R}/\"]\nproxy = 127.0.0.1:{P}\n", ToTheProxy),
            Case::settings(b"[http \"http://127.0.0.1:{R}/a.git/\"]\nproxy = 127.0.0.1:{P}\n", ToTheProxy),
            Case::settings(b"[http \"http://127.0.0.1:{R}/x/../%61.git\"]\nproxy = 127.0.0.1:{P}\n", ToTheProxy),
            Case::settings(b"[http \"http://*.0.0.1:{R}\"]\nproxy = 127.0.0.1:{P}\n", ToTheProxy),
            Case::settings(b"[http \"http://*.*.*.*:{R}\"]\nproxy = 127.0.0.1:{P}\n", ToTheProxy),
            Case::settings(b"[http \"http://*.0.0.1:{R}\"]\nproxy = ftp://127.0.0.1:{P}\n", Nowhere),
            // not this address
            Case::settings(b"[http \"http://127.0.0.1:{R}/a\"]\nproxy = 127.0.0.1:{P}\n", ToTheRemote),
            Case::settings(b"[http \"http://*:{R}\"]\nproxy = 127.0.0.1:{P}\n", ToTheRemote),
            Case::settings(b"[http \"http://1*.0.0.1:{R}\"]\nproxy = 127.0.0.1:{P}\n", ToTheRemote),
            Case::settings(b"[http \"http://127.0.0.1\"]\nproxy = 127.0.0.1:{P}\n", ToTheRemote),
            Case::settings(b"[http \"https://127.0.0.1:{R}\"]\nproxy = 127.0.0.1:{P}\n", ToTheRemote),
            Case::settings(b"[http \"http://bob@127.0.0.1:{R}\"]\nproxy = 127.0.0.1:{P}\n", ToTheRemote),
            Case::settings(b"[http \"http://127.0.0.1:{R}/a.git?x\"]\nproxy = 127.0.0.1:{P}\n", ToTheRemote),
            Case::settings(b"[http \"http://other.example\"]\nproxy\n", ToTheRemote),
            // the closest one counts, wherever it stands; of equals the last
            Case::settings(
                b"[http \"http://127.0.0.1:{R}\"]\nproxy = 127.0.0.1:{P}\n[http]\nproxy = 127.0.0.1:1\n",
                ToTheProxy,
            ),
            Case::settings(
                b"[http \"http://127.0.0.1:{R}/a.git\"]\nproxy = 127.0.0.1:{P}\n[http \"http://127.0.0.1:{R}\"]\nproxy = 127.0.0.1:1\n",
                ToTheProxy,
            ),
            Case::settings(
                b"[http \"http://127.0.0.1:{R}\"]\nproxy = 127.0.0.1:{P}\n[http \"http://*.0.0.1:{R}/a.git\"]\nproxy = 127.0.0.1:1\n",
                ToTheProxy,
            ),
            Case::settings(
                b"[http \"http://*.0.0.1:{R}\"]\nproxy = 127.0.0.1:1\n[http \"http://127.0.0.*:{R}\"]\nproxy = 127.0.0.1:{P}\n",
                ToTheProxy,
            ),
            Case::settings(
                b"[http]\nproxy = 127.0.0.1:{P}\n[http \"http://127.0.0.1:{R}\"]\nproxy = \"\"\n",
                ToTheRemote,
            ),
            Case::settings(
                b"[http \"http://bob@127.0.0.1:{R}\"]\nproxy = 127.0.0.1:{P}\n[http \"http://127.0.0.1:{R}\"]\nproxy = 127.0.0.1:1\n",
                ToTheProxy,
            )
            .at("http://bob@127.0.0.1:{R}/a.git"),
        ],
    );
    assert_eq!(refusals.len(), 1);
    assert!(refusals[0].0.starts_with("http.http://*.0.0.1:"), "{refusals:?}");
}

#[test]
fn the_variables_name_the_proxy_as_for_git() {
    let bench = Bench::new("proxy_variables");
    let refusals = check(
        &bench,
        &[
            Case::variables(&[("http_proxy", "http://127.0.0.1:{P}")], ToTheProxy),
            Case::variables(&[("all_proxy", "http://127.0.0.1:{P}")], ToTheProxy),
            Case::variables(&[("ALL_PROXY", "http://127.0.0.1:{P}")], ToTheProxy),
            Case::variables(&[("ALL_PROXY", "127.0.0.1:1"), ("http_proxy", "127.0.0.1:{P}")], ToTheProxy),
            Case::variables(&[("https_proxy", "http://127.0.0.1:{P}")], ToTheRemote),
            Case::variables(&[("http_proxy", ""), ("all_proxy", "127.0.0.1:{P}")], ToTheRemote),
            Case::settings(b"[http]\nproxy = \"\"\n", ToTheRemote).with(&[("http_proxy", "127.0.0.1:{P}")]),
            Case::settings(b"[http]\nproxy = 127.0.0.1:{P}\n", ToTheProxy).with(&[("http_proxy", "127.0.0.1:1")]),
            // an address that asks for TLS has variables of its own
            Case::variables(&[("https_proxy", "127.0.0.1:{P}")], ToTheProxy).at("https://127.0.0.1:{R}/a.git"),
            Case::variables(&[("HTTPS_PROXY", "127.0.0.1:{P}")], ToTheProxy).at("https://127.0.0.1:{R}/a.git"),
            Case::variables(&[("all_proxy", "127.0.0.1:{P}")], ToTheProxy).at("https://127.0.0.1:{R}/a.git"),
            Case::variables(&[("http_proxy", "127.0.0.1:{P}")], ToTheRemote).at("https://127.0.0.1:{R}/a.git"),
            // unusable
            Case::variables(&[("http_proxy", "ftp://127.0.0.1:{P}")], Nowhere),
            Case::variables(&[("all_proxy", "http=127.0.0.1:{P}")], Nowhere),
            Case::variables(&[("ALL_PROXY", "socks5h://127.0.0.1:{P}")], ToTheProxy).ours(Nowhere),
        ],
    );
    let names: Vec<&str> = refusals.iter().map(|(setting, _)| setting.as_str()).collect();
    let expected = ["http_proxy", "all_proxy", "ALL_PROXY"];
    assert_eq!(names, if cfg!(windows) { &expected[..2] } else { &expected[..] });
}

/// On Windows the names of variables have no case; elsewhere `HTTP_PROXY` is not read, as a web server sets it from a
/// request's header (Git and curl leave it out for that reason).
#[cfg(not(windows))]
#[test]
fn the_variable_in_capitals_is_not_read_for_http() {
    let bench = Bench::new("proxy_capitals");
    check(
        &bench,
        &[
            Case::variables(&[("HTTP_PROXY", "127.0.0.1:{P}")], ToTheRemote),
            Case::variables(&[("ALL_PROXY", "127.0.0.1:{P}"), ("all_proxy", "")], ToTheRemote),
            Case::variables(&[("HTTPS_PROXY", "127.0.0.1:1"), ("https_proxy", "127.0.0.1:{P}")], ToTheProxy)
                .at("https://127.0.0.1:{R}/a.git"),
            Case::settings(b"[http]\nproxy = 127.0.0.1:{P}\n", ToTheProxy)
                .with(&[("NO_PROXY", "127.0.0.1"), ("no_proxy", "other")]),
            Case::settings(b"[http]\nproxy = 127.0.0.1:{P}\n", ToTheProxy)
                .with(&[("NO_PROXY", "127.0.0.1"), ("no_proxy", "")]),
        ],
    );
}

#[test]
fn no_proxy_holds_for_the_settings_too() {
    let bench = Bench::new("no_proxy");
    const PROXY: &[u8] = b"[http]\nproxy = 127.0.0.1:{P}\n";
    let refusals = check(
        &bench,
        &[
            Case::settings(PROXY, ToTheRemote).with(&[("no_proxy", "127.0.0.1")]),
            Case::settings(PROXY, ToTheRemote).with(&[("NO_PROXY", "127.0.0.1")]),
            Case::settings(PROXY, ToTheRemote).with(&[("no_proxy", "*")]),
            Case::settings(PROXY, ToTheRemote).with(&[("no_proxy", "example.com, 127.0.0.1")]),
            Case::settings(PROXY, ToTheProxy).with(&[("no_proxy", "7.0.0.1,*.0.0.1,x;127.0.0.1")]),
            Case::settings(PROXY, ToTheProxy).with(&[("no_proxy", "127.0.0.1:{R}")]),
            Case::settings(b"[remote \"origin\"]\nproxy = 127.0.0.1:{P}\n", ToTheRemote)
                .with(&[("no_proxy", "127.0.0.1")]),
            Case::variables(&[("http_proxy", "127.0.0.1:{P}"), ("no_proxy", "127.0.0.1")], ToTheRemote),
            Case::settings(PROXY, ToTheRemote).with(&[("no_proxy", "LOCALHOST")]).at("http://localhost:{R}/a.git"),
            Case::settings(PROXY, ToTheProxy).with(&[("no_proxy", "calhost,host")]).at("http://localhost:{R}/a.git"),
            // a proxy this address does not use need not be one we know; a value Git cannot read stays an error
            Case::settings(b"[http]\nproxy = socks5://127.0.0.1:1\n", ToTheRemote).with(&[("no_proxy", "127.0.0.1")]),
            Case::settings(b"[http]\nproxy = http://a=b:1\n", ToTheRemote).with(&[("no_proxy", "127.0.0.1")]),
            Case::settings(b"[http]\nproxy = ftp://127.0.0.1:1\n", Nowhere).with(&[("no_proxy", "127.0.0.1")]),
        ],
    );
    assert_eq!(refusals.len(), 1);
}

/// `git://` has a proxy of its own: a program, which the engine never starts.
#[test]
fn a_proxy_program_for_git_addresses_is_refused_by_name() {
    let bench = Bench::new("proxy_program");
    let git_address = "git://127.0.0.1:{R}/a.git";
    let program: &[u8] = b"[core]\ngitProxy = no-such-program-for-tests\n";
    let refusals = check(
        &bench,
        &[
            Case::settings(b"", ToTheRemote).at(git_address),
            Case::settings(program, Nowhere).at(git_address),
            Case::settings(b"[core]\ngitProxy = no-such-program-for-tests for 127.0.0.1:{R}\n", Nowhere)
                .at(git_address),
            Case::variables(&[("GIT_PROXY_COMMAND", "no-such-program-for-tests")], Nowhere).at(git_address),
            Case::settings(b"[core]\ngitProxy\n", Nowhere).at(git_address),
            Case::settings(b"[core]\ngitProxy = x for example.com\n", ToTheRemote).at(git_address),
            Case::settings(b"[core]\ngitProxy = none\ngitProxy = x\n", ToTheRemote).at(git_address),
            Case::settings(program, ToTheRemote).at(git_address).with(&[("GIT_PROXY_COMMAND", "")]),
            // it is about git:// only
            Case::settings(program, ToTheRemote),
        ],
    );
    let names: Vec<&str> = refusals.iter().map(|(setting, _)| setting.as_str()).collect();
    assert_eq!(names, ["core.gitProxy", "core.gitProxy", "GIT_PROXY_COMMAND", "core.gitProxy"]);
}

/// Fetch, push, clone and "Test connection": none of them passes the proxy by, and the message has no password.
#[test]
fn every_operation_refuses_an_unusable_proxy() {
    let bench = Bench::new("proxy_operations");
    type Case<'a> = (&'a [u8], &'a [(&'a str, &'a str)], &'a str);
    let cases: &[Case<'_>] = &[
        (b"[remote \"origin\"]\nproxy = foo://ann:secret-word@127.0.0.1:{P}\n", &[], "remote.origin.proxy"),
        (b"[http]\nproxy = foo://ann:secret-word@127.0.0.1:{P}\n", &[], "http.proxy"),
        (b"[remote \"origin\"]\nproxy = http://ann:secret-word@pr\xf6xy.invalid:1\n", &[], "remote.origin.proxy"),
        (b"", &[("http_proxy", "foo://ann:secret-word@127.0.0.1:{P}")], "http_proxy"),
        // a proxy that is fine, for an http address: libgit2 would send its sign-in to the server
        #[cfg(not(windows))]
        (b"[http]\nproxy = http://ann:secret-word@127.0.0.1:{P}\n", &[], "http.proxy"),
        #[cfg(not(windows))]
        (b"", &[("http_proxy", "http://ann:secret-word@127.0.0.1:{P}")], "http_proxy"),
    ];
    for &(settings, variables, expected) in cases {
        bench.configure(REMOTE, settings);
        let git = bench.engine(variables);
        let location = git.open(&bench.repo).unwrap();
        let target = bench.sandbox.path(&["clone"]);
        let cancel = Cancel::new();
        let address = bench.fill(REMOTE);
        let refused = |name: &str, run: &dyn Fn() -> anyhow::Result<()>| {
            let (went, outcome) = bench.went(run);
            assert_eq!(went, Nowhere, "{name} with {expected}: {outcome:?}");
            let error = outcome.expect_err(name);
            let refusal = network_refused(&error).unwrap_or_else(|| panic!("{name}: {error:#}"));
            assert_eq!(refusal.setting, expected, "{name}");
            assert!(!format!("{error:?}").contains("secret-word"), "{name}: {error:?}");
        };
        refused("fetch", &|| git.fetch(&location, &cancel, None));
        refused("push", &|| git.push(&location, "main", Some("origin"), None));
        refused("test connection", &|| git.check_remote(&location, "origin", &cancel, None));
        if !variables.is_empty() {
            refused("clone", &|| git.clone_repository(&address, &target, &cancel, None).map(|_| ()));
            assert!(!target.exists(), "a refused clone leaves nothing");
            let outer = bench.sandbox.init("outer");
            let recorded = "1".repeat(40);
            let modules = format!("[submodule \"lib\"]\n\tpath = lib\n\turl = {address}\n");
            bench.sandbox.write(&outer, ".gitmodules", &modules);
            common::run(&outer, &["update-index", "--add", "--cacheinfo", &format!("160000,{recorded},lib")]);
            common::run(&outer, &["add", ".gitmodules"]);
            let outer = git.open(&outer).unwrap();
            refused("submodule", &|| {
                git.initialize_submodules(&outer, &["lib".to_string()], None, &cancel).map(|_| ())
            });
        }
    }
}

const CHILD: &str = "SGD_PROXY_CHILD";

/// What only the process or the person's own configuration can hold: a variable and a global setting that are not UTF-8,
/// and a clone, which has no repository's configuration to read. In a child, because both belong to the whole process.
#[cfg(unix)]
#[test]
fn an_unreadable_variable_or_global_setting_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let bytes = std::ffi::OsStr::from_bytes(b"http://pr\xf6xy.invalid:1");
    let cases: [(&str, Option<&std::ffi::OsStr>, &[u8]); 4] = [
        ("http_proxy", Some(bytes), b""),
        ("http.proxy", None, b"[http]\nproxy = http://pr\xf6xy.invalid:1\n"),
        ("remote.origin.proxy", None, b"[remote \"origin\"]\nproxy = http://pr\xf6xy.invalid:1\n"),
        ("http.proxy", None, b"[http]\nproxy = foo://127.0.0.1:1\n"),
    ];
    for (setting, variable, global) in cases {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "unreadable_proxy_child", "--nocapture"]).env(CHILD, setting);
        command.env("SGD_PROXY_GLOBAL_HEX", global.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
        if let Some(value) = variable {
            command.env("http_proxy", value);
        }
        let output = command.output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success() && text.contains("child done"), "{setting}: {text}");
    }
}

#[cfg(unix)]
#[test]
fn unreadable_proxy_child() {
    let Ok(expected) = std::env::var(CHILD) else { return };
    let sandbox = Sandbox::new("proxy_child");
    let hex = std::env::var("SGD_PROXY_GLOBAL_HEX").unwrap();
    let global: Vec<u8> =
        (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap()).collect();
    let file = Path::new(&std::env::var_os("HOME").unwrap()).join(".gitconfig");
    // the test home of this child, made by `Sandbox::new`
    assert!(file.to_string_lossy().contains("simplegit-core-tests-"), "{}", file.display());
    let mut text = std::fs::read(&file).unwrap();
    text.extend_from_slice(&global);
    std::fs::write(&file, text).unwrap();
    let remote = Recorder::start();
    let address = format!("http://127.0.0.1:{}/a.git", remote.port);
    let repo = sandbox.init("repo");
    common::run(&repo, &["remote", "add", "origin", &address]);
    let git = common::native(Vec::new());
    let location = git.open(&repo).unwrap();
    let target = sandbox.path(&["clone"]);
    let results = [
        git.fetch(&location, &Cancel::new(), None),
        git.clone_repository(&address, &target, &Cancel::new(), None).map(|_| ()),
    ];
    assert_eq!(remote.connections(), 0, "{results:?}");
    for result in results {
        let error = result.unwrap_err();
        assert_eq!(network_refused(&error).unwrap_or_else(|| panic!("{error:#}")).setting, expected);
    }
    assert!(!target.exists());
    println!("child done");
}
