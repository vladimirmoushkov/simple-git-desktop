//! What a proxy gets, and what it does with sign-ins, with Git 2.56.1 (libcurl) as the twin: http addresses (the request goes to
//! the proxy, with the whole address in its first line), https addresses (CONNECT), and a proxy that speaks TLS itself. Which
//! proxy is used is in `native_proxy.rs`.
//!
//! libgit2's own HTTP client connected to the server for every http address and wrote the proxy's sign-in into that request.
//! `git.example.test` is known to the proxy only, and the proxy marks what it forwards, so a request that passed it by is seen.
//!
//! Gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, on 127.0.0.1 only, like `native_transport.rs`. Not on Windows: WinHTTP is
//! another client, tested there by the proxy tests of `native_transport.rs`.
#![cfg(any(target_os = "linux", target_os = "macos"))]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{PASSWORD, Scratch, Server, USER, count_launches, init, run_git, serial, try_git};
use sgd_core::{Cancel, Git, needs_sign_in, untrusted_certificate};
use std::path::{Path, PathBuf};

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
    };
}

const PROXY_USER: &str = "carol";
const PROXY_PASSWORD: &str = "proxy-secret-for-tests";
const PROXY_AUTH: &str = "basic:carol:proxy-secret-for-tests";

fn no_launch<T>(body: impl FnOnce() -> T) -> T {
    let (value, launched) = count_launches(body);
    assert_eq!(launched, 0, "the engine started a process");
    value
}

fn engine(more: &[(&str, &str)]) -> Git {
    let mut variables = harness::engine_variables();
    variables.extend(more.iter().map(|(name, value)| (name.to_string(), value.to_string())));
    harness::git(variables)
}

/// A request as the proxy got it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Request {
    connection: String,
    line: String,
    host: String,
    proxy_authorization: Option<String>,
    authorization: Option<String>,
}

fn requests(proxy: &Server) -> Vec<Request> {
    let text = std::fs::read_to_string(format!("{}.heads", proxy.log.display())).unwrap_or_default();
    text.lines()
        .map(|line| {
            // a JSON list of strings; nothing in these heads needs an escape
            let line = line.trim_start_matches("[\"").trim_end_matches("\"]");
            let parts: Vec<String> = line.split("\", \"").map(String::from).collect();
            let field = |name: &str| {
                parts[2..].iter().find_map(|part| {
                    let (key, value) = part.split_once(':')?;
                    key.eq_ignore_ascii_case(name).then(|| value.trim().to_string())
                })
            };
            Request {
                connection: parts[0].clone(),
                line: parts[1].clone(),
                host: field("Host").unwrap_or_default(),
                proxy_authorization: field("Proxy-Authorization"),
                authorization: field("Authorization"),
            }
        })
        .collect()
}

/// Requests without the number of the connection, each once: Git's and the engine's negotiations differ in length.
fn essence(requests: &[Request]) -> Vec<Request> {
    let mut seen: Vec<Request> = Vec::new();
    for request in requests {
        let request = Request { connection: String::new(), ..request.clone() };
        if !seen.contains(&request) {
            seen.push(request);
        }
    }
    seen
}

/// Every request that reached `server` since `before` came from the proxy, and none carried the proxy's sign-in.
fn all_through_the_proxy(server: &Server, before: usize) {
    let log = server.header_log();
    assert!(log.len() > before, "nothing reached the server");
    for line in &log[before..] {
        assert!(line.contains(" via=1.1 sgd-test ") && line.contains(" proxy-auth=no"), "passed the proxy by: {line}");
    }
}

/// A repository `name` with one commit and a tag on `server`; the bare folder and the commit.
fn seeded(server: &Server, scratch: &Scratch, name: &str) -> (PathBuf, String) {
    let bare = server.bare(name);
    let seed = scratch.work(&format!("seed-{name}"));
    // (the first commit can be the same as the client's own)
    harness::commit(&seed, "served.txt", name, "served");
    run_git(&seed, &["tag", "v1"]);
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main", "--tags"]);
    (bare, run_git(&seed, &["rev-parse", "main"]))
}

/// Two working repositories whose remote is `address`, with `http.proxy`: for Git and for the engine.
fn pair(scratch: &Scratch, address: &str, proxy: &str) -> (PathBuf, PathBuf) {
    let make = |name: &str| {
        let _ = std::fs::remove_dir_all(scratch.path(name));
        let work = scratch.work(name);
        run_git(&work, &["remote", "add", "origin", address]);
        run_git(&work, &["config", "http.proxy", proxy]);
        // libgit2 speaks this version only
        run_git(&work, &["config", "protocol.version", "0"]);
        work
    };
    let (git, ours) = (make("git"), make("ours"));
    // for the test's own servers; the engine trusts their certificate by name instead
    run_git(&git, &["config", "http.sslVerify", "false"]);
    (git, ours)
}

#[test]
fn an_http_address_goes_to_the_proxy_in_every_operation_as_with_git() {
    gated!();
    for keep in [false, true] {
        let scratch = Scratch::new("hp_operations");
        let server = &init().servers.http_auth;
        let (bare, tip) = seeded(server, &scratch, "hp");
        let mut options = vec!["--log-heads", "--auth", PROXY_AUTH];
        if keep {
            options.push("--keep-alive");
        }
        let proxy = harness::proxy(if keep { "hp-keep" } else { "hp-close" }, &options);
        // both sign-ins stand in the addresses: neither may be in a request line, or go to the wrong one
        let address = format!("http://{USER}:{PASSWORD}@git.example.test:{}/hp.git", server.port);
        let at = format!("http://{PROXY_USER}:{PROXY_PASSWORD}@127.0.0.1:{}", proxy.port);
        let (theirs, ours) = pair(&scratch, &address, &at);
        let git = engine(&[]);
        let location = git.open(&ours).unwrap();
        let cancel = Cancel::new();
        let reached = server.header_log().len();
        let mut done = 0;
        let mut since = || {
            let all = requests(&proxy);
            let new = essence(&all[done..]);
            done = all.len();
            new
        };

        run_git(&theirs, &["fetch", "--quiet", "origin"]);
        let gits = since();
        no_launch(|| git.fetch(&location, &cancel, None)).unwrap_or_else(|error| panic!("{error:#}"));
        assert_eq!(since(), gits, "fetch, keep-alive {keep}");
        assert_eq!(run_git(&ours, &["rev-parse", "refs/remotes/origin/main"]), tip);
        assert!(gits.iter().any(|request| request.line.starts_with("POST http://git.example.test:")), "{gits:?}");
        assert!(gits.iter().any(|request| request.proxy_authorization.is_some() && request.authorization.is_some()));

        // the same branch name for both: the server's answers are the same then
        run_git(&theirs, &["push", "--quiet", "origin", "main:refs/heads/pushed"]);
        let gits = since();
        run_git(&bare, &["update-ref", "-d", "refs/heads/pushed"]);
        run_git(&ours, &["checkout", "--quiet", "-b", "pushed"]);
        no_launch(|| git.push(&location, "pushed", Some("origin"), None)).unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(since(), gits, "push, keep-alive {keep}");
        assert_eq!(run_git(&bare, &["rev-parse", "pushed"]), run_git(&ours, &["rev-parse", "pushed"]));

        run_git(&theirs, &["ls-remote", "--quiet", "origin"]);
        let gits = since();
        no_launch(|| git.check_remote(&location, "origin", &cancel, None)).unwrap();
        assert_eq!(since(), gits, "test connection, keep-alive {keep}");

        // no repository yet: the proxy is in the variables. (The engine takes no password in an address that is typed.)
        let through = engine(&[("http_proxy", &at)]);
        let address = format!("http://git.example.test:{}/hp.git", server.port);
        through.set_session_credential(&address, USER, PASSWORD);
        let clone = scratch.path("clone");
        no_launch(|| through.clone_repository(&address, &clone, &cancel, None)).unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(run_git(&clone, &["rev-parse", "HEAD"]), tip);
        assert!(!since().is_empty());

        let outer = scratch.work("outer");
        let modules = format!("[submodule \"lib\"]\n\tpath = lib\n\turl = {address}\n");
        std::fs::write(outer.join(".gitmodules"), modules).unwrap();
        run_git(&outer, &["update-index", "--add", "--cacheinfo", &format!("160000,{tip},lib")]);
        run_git(&outer, &["add", ".gitmodules"]);
        let outer_location = through.open(&outer).unwrap();
        no_launch(|| through.initialize_submodules(&outer_location, &["lib".to_string()], None, &cancel))
            .unwrap_or_else(|error| panic!("{error:#}"));
        assert_eq!(run_git(&outer.join("lib"), &["rev-parse", "HEAD"]), tip);
        assert!(!since().is_empty());

        all_through_the_proxy(server, reached);
        let all = requests(&proxy);
        for request in &all {
            assert!(!request.line.contains('@') && !request.line.contains(PASSWORD), "{request:?}");
            // the server's sign-in is for the server's own question, inside a request the proxy accepted
            assert!(request.authorization.is_none() || request.proxy_authorization.is_some(), "{request:?}");
        }
        let connections: std::collections::BTreeSet<&String> = all.iter().map(|request| &request.connection).collect();
        assert_eq!(connections.len() < all.len(), keep, "{} connections for {} requests", connections.len(), all.len());
    }
}

/// A wrong password ends at the proxy: the server gets nothing, and it is not the server's sign-in that is asked for.
#[test]
fn a_wrong_sign_in_at_the_proxy_ends_there() {
    gated!();
    let scratch = Scratch::new("hp_wrong");
    let server = &init().servers.http;
    seeded(server, &scratch, "hp-wrong");
    let proxy = harness::proxy("hp-wrong", &["--log-heads", "--keep-alive", "--auth", PROXY_AUTH]);
    let address = format!("http://git.example.test:{}/hp-wrong.git", server.port);
    let reached = server.header_log().len();
    for sign_in in ["carol:not-the-password@", ""] {
        let (theirs, ours) = pair(&scratch, &address, &format!("http://{sign_in}127.0.0.1:{}", proxy.port));
        let before = requests(&proxy).len();
        let (worked, said) = try_git(&theirs, &["fetch", "origin"]);
        assert!(!worked && said.contains("407"), "{said}");
        let gits = requests(&proxy)[before..].to_vec();
        let before = requests(&proxy).len();
        let git = engine(&[]);
        let location = git.open(&ours).unwrap();
        let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
        assert_eq!(essence(&requests(&proxy)[before..]), essence(&gits), "{sign_in:?}");
        assert!(needs_sign_in(&error).is_none(), "{error:#}");
        let said = format!("{error:#}");
        assert!(said.contains("proxy") && said.contains("407") && !said.contains("not-the-password"), "{said}");
    }
    assert_eq!(server.header_log().len(), reached, "the server was contacted");
}

/// A redirect to another place on the same server, on a connection to the proxy that stays open.
#[test]
fn a_redirect_behind_the_proxy_goes_through_it_on_the_same_connection() {
    gated!();
    let scratch = Scratch::new("hp_redirect");
    let server = &init().servers.http_redirect;
    let (_, tip) = seeded(server, &scratch, "hp-moved");
    let proxy = harness::proxy("hp-redirect", &["--log-heads", "--keep-alive", "--auth", PROXY_AUTH]);
    let address = format!("http://git.example.test:{}/moved/hp-moved.git", server.port);
    let at = format!("http://{PROXY_USER}:{PROXY_PASSWORD}@127.0.0.1:{}", proxy.port);
    let (theirs, ours) = pair(&scratch, &address, &at);
    run_git(&theirs, &["fetch", "--quiet", "origin"]);
    let gits = requests(&proxy);
    let git = engine(&[]);
    let location = git.open(&ours).unwrap();
    no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_or_else(|error| panic!("{error:#}"));
    let all = requests(&proxy);
    let mine = &all[gits.len()..];
    assert_eq!(essence(mine), essence(&gits));
    assert_eq!(run_git(&ours, &["rev-parse", "refs/remotes/origin/main"]), tip);
    // (a second connection of the fetch would be the one for tags)
    let first = &mine[0].connection;
    let on_the_first: Vec<&str> =
        mine.iter().filter(|r| &r.connection == first).map(|r| r.line.split(' ').nth(1).unwrap()).collect();
    assert!(on_the_first.iter().any(|target| target.contains("/moved/")), "{mine:?}");
    assert!(on_the_first.iter().any(|target| !target.contains("/moved/")), "{mine:?}");
}

/// A redirect from http (port 80) to https (port 443) of the same host: first the proxy's own connection, then a tunnel. The
/// proxy has these ports of the fictional name elsewhere.
#[test]
fn a_redirect_from_http_to_https_behind_the_proxy_becomes_a_tunnel() {
    gated!();
    for keep in [false, true] {
        let scratch = Scratch::new("hp_upgrade");
        let secure = &init().servers.https_auth;
        let (_, tip) = seeded(secure, &scratch, "hp-secure");
        let target = "https://git.example.test/hp-secure.git/info/refs?service=git-upload-pack";
        let name = if keep { "hp-upgrade-keep" } else { "hp-upgrade-close" };
        let plain = harness::fixture(name, &["--mode", "redirect", "--to", target]);
        let (http, https) = (format!("80:{}", plain.port), format!("443:{}", secure.port));
        let mut options = vec!["--log-heads", "--auth", PROXY_AUTH, "--map-port", &http, "--map-port", &https];
        if keep {
            options.push("--keep-alive");
        }
        let proxy = harness::proxy(name, &options);
        let at = format!("http://{PROXY_USER}:{PROXY_PASSWORD}@127.0.0.1:{}", proxy.port);
        let (theirs, ours) = pair(&scratch, "http://git.example.test/hp-secure.git", &at);
        // (Git asks a program for the sign-in at the new address)
        let helper = format!("credential.helper=!f() {{ echo username={USER}; echo password={PASSWORD}; }}; f");
        run_git(&theirs, &["-c", &helper, "fetch", "--quiet", "origin"]);
        let gits = requests(&proxy);
        let git = engine(&[]);
        let certificate = harness::der_of(&init().root.join("tls").join("cert.pem"));
        // (the engine keeps the port the connection began with)
        for port in [80, 443] {
            git.trust_certificate("git.example.test", port, &certificate);
        }
        git.set_session_credential("https://git.example.test/hp-secure.git", USER, PASSWORD);
        let location = git.open(&ours).unwrap();
        no_launch(|| git.fetch(&location, &Cancel::new(), None))
            .unwrap_or_else(|error| panic!("{error:#}\n{:?}", requests(&proxy)));
        let mine = requests(&proxy)[gits.len()..].to_vec();
        assert_eq!(essence(&mine), essence(&gits), "keep-alive {keep}");
        assert_eq!(run_git(&ours, &["rev-parse", "refs/remotes/origin/main"]), tip);
        assert!(mine.iter().any(|request| request.line.starts_with("CONNECT git.example.test:443 ")), "{mine:?}");
        assert!(mine.iter().all(|request| request.authorization.is_none()), "for the server only: {mine:?}");
    }
}

/// The proxy's sign-in for a tunnel: the proxy gets it, on its question, and never the server's.
#[test]
fn a_tunnel_gets_the_proxys_sign_in_and_not_the_servers() {
    gated!();
    for (keep, option) in [("close", ""), ("keep", "--keep-alive")] {
        let scratch = Scratch::new("hp_tunnel");
        let secure = &init().servers.https_auth;
        let (_, tip) = seeded(secure, &scratch, "hp-tunnel");
        let mut options = vec!["--log-heads", "--auth", PROXY_AUTH];
        options.extend(Some(option).filter(|option| !option.is_empty()));
        let proxy = harness::proxy(&format!("hp-tunnel-{keep}"), &options);
        let at = format!("http://{PROXY_USER}:{PROXY_PASSWORD}@127.0.0.1:{}", proxy.port);
        let address = format!("https://{USER}:{PASSWORD}@git.example.test:{}/hp-tunnel.git", secure.port);
        let (theirs, ours) = pair(&scratch, &address, &at);
        let reached = secure.header_log().len();
        run_git(&theirs, &["fetch", "--quiet", "origin"]);
        let gits = requests(&proxy);
        let git = engine(&[]);
        let certificate = harness::der_of(&init().root.join("tls").join("cert.pem"));
        git.trust_certificate("git.example.test", secure.port, &certificate);
        let location = git.open(&ours).unwrap();
        no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_or_else(|error| panic!("{error:#}"));
        assert_eq!(run_git(&ours, &["rev-parse", "refs/remotes/origin/main"]), tip);
        let mine = requests(&proxy)[gits.len()..].to_vec();
        assert_eq!(essence(&mine), essence(&gits), "{keep}");
        assert!(mine.iter().all(|r| r.line.starts_with("CONNECT ") && r.authorization.is_none()), "{mine:?}");
        let log = secure.header_log();
        assert!(log.len() > reached && log[reached..].iter().all(|line| line.contains(" proxy-auth=no")), "{log:?}");
    }
}

/// The certificate of a server behind a proxy is asked about as that of any other: at once, by the server's name and with its own
/// certificate, however often it is refused, and the operation goes on when the person trusts it.
#[test]
fn the_certificate_of_a_server_behind_a_proxy_is_asked_about() {
    gated!();
    let scratch = Scratch::new("hp_asked");
    let secure = &init().servers.https_auth;
    let (bare, tip) = seeded(secure, &scratch, "hp-asked");
    let shown = harness::der_of(&init().root.join("tls").join("cert.pem"));
    let other = harness::der_of(&harness::certificate("hp-asked-other").0);
    let target = "https://git.example.test/hp-asked.git/info/refs?service=git-upload-pack";
    let moved = harness::fixture("hp-asked-moved", &["--mode", "redirect", "--to", target]);
    let (http, https) = (format!("80:{}", moved.port), format!("443:{}", secure.port));
    for keep in [false, true] {
        let mut options = vec!["--log-heads", "--map-port", &http, "--map-port", &https];
        options.extend(keep.then_some("--keep-alive"));
        let proxy = harness::proxy(&format!("hp-asked-{keep}"), &options);
        let at = format!("http://127.0.0.1:{}", proxy.port);
        let address = format!("https://{USER}:{PASSWORD}@git.example.test:{}/hp-asked.git", secure.port);
        let (_, ours) = pair(&scratch, &address, &at);
        let git = engine(&[]);
        let location = git.open(&ours).unwrap();
        run_git(&ours, &["checkout", "--quiet", "-b", &format!("asked-{keep}")]);
        let asked = |what: &str, ended: anyhow::Result<()>| {
            let error = ended.unwrap_err();
            let asks = untrusted_certificate(&error).unwrap_or_else(|| panic!("{what}, keep-alive {keep}: {error:#}"));
            assert_eq!((asks.host.as_str(), &asks.der), ("git.example.test", &shown), "{what}, keep-alive {keep}");
            asks.port
        };
        let fetch = || no_launch(|| git.fetch(&location, &Cancel::new(), None)).map(drop);
        let push = || no_launch(|| git.push(&location, &format!("asked-{keep}"), Some("origin"), None)).map(drop);
        for _ in 0..20 {
            assert_eq!(asked("a fetch", fetch()), secure.port);
        }
        assert_eq!(asked("a push", push()), secure.port);
        // a server that shows another certificate than the one that is trusted
        git.trust_certificate("git.example.test", secure.port, &other);
        asked("another certificate", fetch());
        // an http address that leads to this server
        run_git(&ours, &["remote", "set-url", "origin", "http://git.example.test/hp-asked.git"]);
        asked("a redirect", fetch());
        assert!(requests(&proxy).iter().all(|request| request.authorization.is_none()), "{:?}", requests(&proxy));
        run_git(&ours, &["remote", "set-url", "origin", &address]);
        git.trust_certificate("git.example.test", secure.port, &shown);
        fetch().unwrap_or_else(|error| panic!("{error:#}"));
        assert_eq!(run_git(&ours, &["rev-parse", "refs/remotes/origin/main"]), tip);
        push().unwrap_or_else(|error| panic!("{error:#}"));
        assert_eq!(run_git(&bare, &["rev-parse", &format!("asked-{keep}")]), run_git(&ours, &["rev-parse", "HEAD"]));
    }
}

/// A proxy that closes the connection after its question for a sign-in and does not say so. Git (libcurl) does not ask for the
/// tunnel again: "Proxy CONNECT aborted". Neither does the engine; nothing went past the proxy.
#[test]
fn a_tunnel_is_not_asked_for_again_when_the_proxy_hangs_up() {
    gated!();
    let scratch = Scratch::new("hp_hang_up");
    let secure = &init().servers.https_auth;
    seeded(secure, &scratch, "hp-hang-up");
    let proxy = harness::proxy("hp-hang-up", &["--log-heads", "--auth", PROXY_AUTH, "--close-silently"]);
    let at = format!("http://{PROXY_USER}:{PROXY_PASSWORD}@127.0.0.1:{}", proxy.port);
    let address = format!("https://git.example.test:{}/hp-hang-up.git", secure.port);
    let (theirs, ours) = pair(&scratch, &address, &at);
    let reached = secure.header_log().len();
    let (worked, said) = try_git(&theirs, &["fetch", "origin"]);
    assert!(!worked, "Git: {said}");
    let gits = requests(&proxy);
    let git = engine(&[]);
    let location = git.open(&ours).unwrap();
    let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
    assert_eq!(essence(&requests(&proxy)[gits.len()..]), essence(&gits), "{error:#}");
    assert!(needs_sign_in(&error).is_none() && untrusted_certificate(&error).is_none(), "{error:#}");
    assert_eq!(secure.header_log().len(), reached, "the server was contacted");
}

/// A server that closes each connection without a word, on http and on https, directly and through a tunnel: every request but the
/// first meets a closed connection, and the operation goes on as in Git.
#[test]
fn a_server_that_closes_its_connections_without_a_word_is_asked_again() {
    gated!();
    let tls = init().root.join("tls");
    let (cert, key) = (tls.join("cert.pem"), tls.join("key.pem"));
    let proxy = harness::proxy("hp-silent", &["--log-heads", "--auth", PROXY_AUTH]);
    let at = format!("http://{PROXY_USER}:{PROXY_PASSWORD}@127.0.0.1:{}", proxy.port);
    for (secure, through) in [(false, false), (true, false), (true, true)] {
        let what = format!("https: {secure}, through a tunnel: {through}");
        let scratch = Scratch::new("hp_silent");
        let mut options = vec!["--close-silently", "--user", USER, "--password", PASSWORD];
        if secure {
            options.extend(["--tls-cert", cert.to_str().unwrap(), "--tls-key", key.to_str().unwrap()]);
        }
        let server = harness::backend(&format!("hp-silent-{secure}-{through}"), &options);
        let (bare, tip) = seeded(&server, &scratch, "hp-silent");
        let scheme = if secure { "https" } else { "http" };
        let host = if through { "git.example.test" } else { "127.0.0.1" };
        let address = format!("{scheme}://{USER}:{PASSWORD}@{host}:{}/hp-silent.git", server.port);
        let (theirs, ours) = pair(&scratch, &address, if through { &at } else { "" });
        run_git(&theirs, &["fetch", "--quiet", "origin"]);
        run_git(&theirs, &["push", "--quiet", "origin", "main:refs/heads/gits"]);

        let git = engine(&[]);
        git.trust_certificate(host, server.port, &harness::der_of(&cert));
        let location = git.open(&ours).unwrap();
        run_git(&ours, &["checkout", "--quiet", "-b", "pushed"]);
        no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_or_else(|e| panic!("{what}: {e:#}"));
        assert_eq!(run_git(&ours, &["rev-parse", "refs/remotes/origin/main"]), tip, "{what}");
        no_launch(|| git.push(&location, "pushed", Some("origin"), None)).unwrap_or_else(|e| panic!("{what}: {e:#}"));
        assert_eq!(run_git(&bare, &["rev-parse", "pushed"]), run_git(&ours, &["rev-parse", "pushed"]), "{what}");
    }
}

// ---- a proxy that speaks TLS ---------------------------------------------------------------------------------------

/// These repositories take no older TLS than 1.3.
fn limited(works: &[&Path]) {
    for work in works {
        run_git(work, &["config", "http.sslVersion", "tlsv1.3"]);
    }
}

const CHILD: &str = "SGD_HTTPS_PROXY_CHILD";

/// The certificates the system trusts come from `SSL_CERT_FILE`, which OpenSSL reads once: a child process has the test's.
#[test]
fn a_proxy_that_speaks_tls_is_trusted_by_the_system_only() {
    gated!();
    let (cert, key, _) = harness::certificate("https-proxy");
    let (other_cert, other_key, _) = harness::certificate("https-proxy-other");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "https_proxy_child", "--nocapture"])
        .env(CHILD, "1")
        .env("SSL_CERT_FILE", cert.with_file_name("ca.pem"))
        .env("SGD_CERTIFICATES", std::env::join_paths([&cert, &key, &other_cert, &other_key]).unwrap())
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success() && said.contains("child: 10 cases"), "{:?}: {said}", output.status);
}

#[test]
fn https_proxy_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let _serial = serial();
    let files: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("SGD_CERTIFICATES").unwrap()).collect();
    let text = |path: &Path| path.to_str().unwrap().to_string();
    let authority = text(&files[0].with_file_name("ca.pem"));
    let scratch = Scratch::new("hp_tls");
    let (mut cases, mut skipped) = (0, 0);
    // the host the proxy is called by, where it listens, which certificate it shows (for `localhost` and 127.0.0.1), and
    // whether it speaks TLS 1.2 where http.sslVersion asks for 1.3: that is for the server alone
    for (host, bind, own, works, is_older) in [
        ("localhost", "127.0.0.1", true, true, false),
        ("127.0.0.1", "127.0.0.1", true, true, false),
        ("127.0.0.2", "127.0.0.2", true, false, false),
        ("localhost", "127.0.0.1", false, false, false),
        ("localhost", "127.0.0.1", true, true, true),
    ] {
        // (a Mac has no other address than 127.0.0.1 there, until somebody adds one)
        if std::net::TcpListener::bind((bind, 0)).is_err() {
            assert!(cfg!(target_os = "macos") && bind == "127.0.0.2", "{bind} cannot be listened at");
            skipped += 2;
            continue;
        }
        let (cert, key) = if own { (&files[0], &files[1]) } else { (&files[2], &files[3]) };
        let (cert, key) = (text(cert), text(key));
        for secure in [false, true] {
            let what = format!(
                "proxy {host} at {bind}, trusted certificate: {own}, https address: {secure}, TLS 1.2: {is_older}"
            );
            let name = format!("hp-tls-{cases}");
            let mut options = vec!["--log-heads", "--auth", PROXY_AUTH, "--bind", bind, "--cert", &cert, "--key", &key];
            options.extend(is_older.then_some("--tls-1-2"));
            let proxy = harness::proxy(&name, &options);
            let at = format!("https://{PROXY_USER}:{PROXY_PASSWORD}@{host}:{}", proxy.port);
            let (server, scheme) =
                if secure { (&init().servers.https_auth, "https") } else { (&init().servers.http_auth, "http") };
            let (_, tip) = seeded(server, &scratch, &name);
            let address = format!("{scheme}://{USER}:{PASSWORD}@git.example.test:{}/{name}.git", server.port);
            let (theirs, ours) = pair(&scratch, &address, &at);
            if is_older {
                limited(&[&ours]);
                // (Git on a Mac has the system's libcurl, which cannot be asked for TLS 1.3; what goes to the proxy is the same)
                if !cfg!(target_os = "macos") {
                    limited(&[&theirs]);
                }
            }
            let reached = server.header_log().len();
            let authority = format!("http.proxySSLCAInfo={authority}");
            let (worked, said) = try_git(&theirs, &["-c", &authority, "fetch", "origin"]);
            assert_eq!(worked, works, "Git, {what}: {said}");
            let gits = requests(&proxy);

            let git = engine(&[]);
            let der = harness::der_of(&init().root.join("tls").join("cert.pem"));
            if works && secure {
                let error = git.fetch(&git.open(&ours).unwrap(), &Cancel::new(), None).unwrap_err();
                let asks = untrusted_certificate(&error).unwrap_or_else(|| panic!("{what}: {error:#}"));
                assert_eq!(
                    (asks.host.as_str(), asks.port, &asks.der),
                    ("git.example.test", server.port, &der),
                    "{what}"
                );
            }
            git.trust_certificate("git.example.test", server.port, &der);
            // what the person trusts for a server does not count for a proxy
            git.trust_certificate(host, proxy.port, &harness::der_of(Path::new(&cert)));
            let location = git.open(&ours).unwrap();
            let (after_git, before) = (server.header_log().len(), requests(&proxy).len());
            let outcome = no_launch(|| git.fetch(&location, &Cancel::new(), None));
            let mine = requests(&proxy)[before..].to_vec();
            assert_eq!(essence(&mine), essence(&gits), "{what}: {outcome:?}");
            if works {
                outcome.unwrap_or_else(|error| panic!("{what}: {error:#}"));
                assert_eq!(run_git(&ours, &["rev-parse", "refs/remotes/origin/main"]), tip, "{what}");
                assert!(!mine.is_empty());
                if !secure {
                    all_through_the_proxy(server, reached);
                }
            } else {
                let error = outcome.unwrap_err();
                assert!(mine.is_empty(), "{what}: {mine:?}");
                assert_eq!(server.header_log().len(), after_git, "{what}");
                assert!(untrusted_certificate(&error).is_none(), "{what}: the server's certificate was asked about");
                assert!(format!("{error:#}").contains("the certificate of the proxy"), "{what}: {error:#}");
            }
            if is_older && secure {
                // the server behind it is not let off
                let old = ["--tls-cert", &cert, "--tls-key", &key, "--tls-version", "1.2"];
                let old = harness::backend("hp-tls-1.2", &old);
                let address = format!("https://git.example.test:{}/r.git", old.port);
                let (theirs, ours) = pair(&scratch, &address, &at);
                limited(&[&theirs, &ours]);
                assert!(!try_git(&theirs, &["-c", &authority, "-c", "http.sslVerify=false", "fetch", "origin"]).0);
                let error = git.fetch(&git.open(&ours).unwrap(), &Cancel::new(), None).unwrap_err();
                let said = format!("{error:#}");
                assert!(said.contains("http.sslVersion allows no version of TLS before 1.3"), "{said}");
            }
            cases += 1;
        }
    }
    println!("child: {} cases, {skipped} of them not possible on this system", cases + skipped);
}
