//! Which `http.*` settings count for an address, with Git 2.56.1 as the twin: `http.<url>.<key>` before the general one
//! wherever it is in the file, `*` in a host, a user name, an empty value. Seen from the outside: the headers a server
//! receives, and whether Git sends anything to a server whose certificate it cannot check.
//!
//! Gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, on 127.0.0.1 only, like `native_transport.rs`.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, Server, run_git, serial};
use sgd_core::{Cancel, Git, network_refused, untrusted_certificate};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
    };
}

/// A server that has nothing (404) and keeps the `X-` headers of every request.
fn listener() -> (u16, Arc<Mutex<Vec<Vec<String>>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let kept = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
            let head: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
            if head.is_empty() {
                continue;
            }
            kept.lock().unwrap().push(head.into_iter().filter(|line| line.to_lowercase().starts_with("x-")).collect());
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    (port, seen)
}

/// A repository whose `origin` is `address`, with `settings` at the end of its configuration.
fn repository(scratch: &Scratch, name: &str, address: &str, settings: &str) -> PathBuf {
    let work = scratch.work(name);
    run_git(&work, &["remote", "add", "origin", address]);
    let file = work.join(".git").join("config");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text + settings).unwrap();
    work
}

/// The requests a server of `harness::fixture` got (it notes its connections too).
fn requests(server: &Server) -> Vec<String> {
    server.log_lines().into_iter().filter(|line| line.starts_with("REQ ")).collect()
}

fn engine(more: &[(&str, &str)]) -> Git {
    let mut variables = harness::engine_variables();
    variables.extend(more.iter().map(|(name, value)| (name.to_string(), value.to_string())));
    Git::native(variables)
}

#[test]
fn a_server_receives_the_extra_headers_git_sends() {
    gated!();
    let scratch = Scratch::new("http_headers");
    // `{port}`; the address, the settings, what Git sends
    let cases: &[(&str, &str, &str, &[&str])] = &[
        (
            "the general one after the one for the address",
            "http://127.0.0.1:{port}/a.git",
            "[http \"http://127.0.0.1:{port}/\"]\nextraHeader = X-Own: 1\n[http]\nextraHeader = X-General: 1\n",
            &["X-Own: 1"],
        ),
        (
            "the general one before it",
            "http://127.0.0.1:{port}/a.git",
            "[http]\nextraHeader = X-General: 1\n[http \"http://127.0.0.1:{port}/\"]\nextraHeader = X-Own: 1\n",
            &["X-General: 1", "X-Own: 1"],
        ),
        (
            "a longer path after a shorter one, and the other way round",
            "http://127.0.0.1:{port}/a/b.git",
            "[http \"http://127.0.0.1:{port}/a\"]\nextraHeader = X-Long: 1\n\
             [http \"http://127.0.0.1:{port}\"]\nextraHeader = X-Short: 1\n\
             [http \"http://127.0.0.1:{port}/a/\"]\nextraHeader = X-Long: 2\n",
            &["X-Long: 1", "X-Long: 2"],
        ),
        (
            "part of a folder's name is not the folder",
            "http://127.0.0.1:{port}/abc.git",
            "[http \"http://127.0.0.1:{port}/ab\"]\nextraHeader = X-Part: 1\n",
            &[],
        ),
        (
            "a star for a part of the host",
            "http://127.0.0.1:{port}/a.git",
            "[http \"http://*.0.0.1:{port}/\"]\nextraHeader = X-Star: 1\n\
             [http \"http://*.0.1:{port}/\"]\nextraHeader = X-Fewer: 1\n",
            &["X-Star: 1"],
        ),
        (
            "a star after the exact host",
            "http://127.0.0.1:{port}/a.git",
            "[http \"http://127.0.0.1:{port}/\"]\nextraHeader = X-Exact: 1\n\
             [http \"http://*.0.0.1:{port}/\"]\nextraHeader = X-Star: 1\n",
            &["X-Exact: 1"],
        ),
        (
            "the user name of the address",
            "http://alice@127.0.0.1:{port}/a.git",
            "[http \"http://alice@127.0.0.1:{port}/\"]\nextraHeader = X-Alice: 1\n\
             [http \"http://127.0.0.1:{port}/\"]\nextraHeader = X-Anybody: 1\n\
             [http \"http://bob@127.0.0.1:{port}/\"]\nextraHeader = X-Bob: 1\n",
            &["X-Alice: 1"],
        ),
        (
            "a user name the address does not have",
            "http://127.0.0.1:{port}/a.git",
            "[http \"http://alice@127.0.0.1:{port}/\"]\nextraHeader = X-Alice: 1\n",
            &[],
        ),
        (
            "an empty one in the middle",
            "http://127.0.0.1:{port}/a.git",
            "[http]\nextraHeader = X-One: 1\nextraHeader =\nextraHeader = X-Two: 1\n",
            &["X-Two: 1"],
        ),
        (
            "an empty one at the end",
            "http://127.0.0.1:{port}/a.git",
            "[http]\nextraHeader = X-One: 1\n[http \"http://127.0.0.1:{port}/\"]\nextraHeader =\n",
            &[],
        ),
        (
            "capitals of the host, another port",
            "http://localhost:{port}/a.git",
            "[http \"HTTP://LocalHost:{port}\"]\nextraHeader = X-Host: 1\n[http \"http://localhost\"]\nextraHeader = X-Port: 1\n",
            &["X-Host: 1"],
        ),
    ];
    let mut failures = Vec::new();
    for (index, (name, address, settings, expected)) in cases.iter().enumerate() {
        let mut found = Vec::new();
        for side in ["git", "ours"] {
            let (port, seen) = listener();
            let fill = |text: &str| text.replace("{port}", &port.to_string());
            let work = repository(&scratch, &format!("{side}-{index}"), &fill(address), &fill(settings));
            if side == "git" {
                let (reached, said) = harness::try_git(&work, &["fetch"]);
                assert!(!reached, "{name}: {said}");
            } else {
                engine(&[]).fetch(&engine(&[]).open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
            }
            let requests = seen.lock().unwrap().clone();
            assert!(!requests.is_empty(), "{name}: nothing reached the server ({side})");
            found.push(requests[0].clone());
        }
        assert_eq!(found[0], *expected, "{name}: what Git sends");
        if found[0] != found[1] {
            failures.push(format!("{name}: Git sends {:?}, the engine {:?}", found[0], found[1]));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Git asks a server whose certificate is not trusted only when `http.sslVerify` is off for its address: the engine
/// refuses exactly those, by the setting's name.
#[test]
fn the_certificate_check_is_off_where_git_has_it_off() {
    gated!();
    let scratch = Scratch::new("http_verify");
    let (cert, key, _) = harness::certificate("http-settings");
    let text = |path: &PathBuf| path.to_str().unwrap().replace('\\', "/");
    let cases: &[(&str, &str, bool)] = &[
        ("not set", "", true),
        ("empty", "[http]\nsslVerify =\n", false),
        ("without a value", "[http]\nsslVerify\n", true),
        ("a number", "[http]\nsslVerify = 0\n", false),
        (
            "on for the address, then off for all",
            "[http \"{server}\"]\nsslVerify = true\n[http]\nsslVerify = false\n",
            true,
        ),
        (
            "off for the address, then on for all",
            "[http \"{server}\"]\nsslVerify = false\n[http]\nsslVerify = true\n",
            false,
        ),
        ("off for any host", "[http \"https://*:{port}\"]\nsslVerify = false\n", false),
        (
            "off for a user the address does not name",
            "[http \"https://alice@localhost:{port}\"]\nsslVerify = false\n",
            true,
        ),
    ];
    let mut failures = Vec::new();
    for (index, (name, settings, checked)) in cases.iter().enumerate() {
        let mut asked = Vec::new();
        for side in ["git", "ours"] {
            let arguments = ["--mode", "certswap", "--cert", &text(&cert), "--key", &text(&key)].map(String::from);
            let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
            let server: Server = harness::fixture(&format!("verify-{side}-{index}"), &arguments);
            let fill = |text: &str| {
                let port = server.port.to_string();
                text.replace("{server}", &format!("https://localhost:{port}")).replace("{port}", &port)
            };
            let address = format!("https://localhost:{}/a.git", server.port);
            let work = repository(&scratch, &format!("{side}-{index}"), &address, &fill(settings));
            if side == "git" {
                harness::try_git(&work, &["-c", "credential.helper=", "fetch"]);
                asked.push(!requests(&server).is_empty());
            } else {
                let git = engine(&[]);
                let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
                assert!(requests(&server).is_empty(), "{name}: a request was sent: {error:#}");
                let refused = network_refused(&error).is_some_and(|refused| refused.setting == "http.sslVerify");
                assert!(refused || untrusted_certificate(&error).is_some(), "{name}: {error:#}");
                asked.push(refused);
            }
        }
        assert_eq!(asked[0], !checked, "{name}: what Git does");
        if asked[0] != asked[1] {
            failures.push(format!("{name}: Git checks the certificate: {}, the engine: {}", !asked[0], !asked[1]));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `GIT_SSL_CAINFO` counts beside an `http.sslCAInfo` of any value: Git trusts that file's authorities, which this engine
/// does not do and says so. (Not on Windows, whose Git reads the system's store.)
#[cfg(not(windows))]
#[test]
fn the_variable_for_a_certificate_file_counts_beside_an_empty_setting() {
    gated!();
    let scratch = Scratch::new("http_authority");
    let (cert, key, _) = harness::certificate("http-settings");
    let (cert, key) = (cert.to_str().unwrap(), key.to_str().unwrap());
    let server = harness::fixture("authority", &["--mode", "certswap", "--cert", cert, "--key", key]);
    let address = format!("https://localhost:{}/a.git", server.port);
    let work = repository(&scratch, "work", &address, "[http]\nsslCAInfo =\n");
    let git = engine(&[("GIT_SSL_CAINFO", cert)]);
    let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
    assert_eq!(network_refused(&error).unwrap_or_else(|| panic!("{error:#}")).setting, "GIT_SSL_CAINFO");
    assert!(requests(&server).is_empty());
    // Git: refused by the check without the variable, a request with it
    harness::try_git(&work, &["-c", "credential.helper=", "fetch"]);
    assert!(requests(&server).is_empty(), "the variable makes no difference to Git");
    let mut command = harness::oracle_command(&work);
    command.args(["-c", "credential.helper=", "fetch"]).env("GIT_SSL_CAINFO", cert).output().unwrap();
    assert!(!requests(&server).is_empty(), "Git did not use the variable");
}
