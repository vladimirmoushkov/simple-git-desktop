//! Which `http.*` settings count for an address, with Git 2.56.1 as the twin: `http.<url>.<key>` before the general one
//! wherever it is in the file, `*` in a host, a user name, an empty value. Seen from the outside: the headers a server
//! receives, and whether Git sends anything to a server whose certificate it cannot check.
//!
//! Gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, on 127.0.0.1 only, like `native_transport.rs`.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, Server, run_git, serial};
use sgd_core::{
    Cancel, CredentialStore, Git, StoredCredential, network_refused, redirect_refused, untrusted_certificate,
};
use std::io::{BufRead, BufReader, Read, Write};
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

// (behind the macro that it uses)
#[path = "native_http_settings/protections.rs"]
mod protections;

/// A server that has nothing (404) and keeps the `X-` headers of every request.
fn listener() -> (u16, Arc<Mutex<Vec<Vec<String>>>>) {
    listener_with("404 Not Found", "x-")
}

/// A server that gives every request the answer `status`, and keeps the headers that start with `kept` (small letters).
fn listener_with(status: &'static str, wanted: &'static str) -> (u16, Arc<Mutex<Vec<Vec<String>>>>) {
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
            kept.lock()
                .unwrap()
                .push(head.into_iter().filter(|line| line.to_lowercase().starts_with(wanted)).collect());
            let answer = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(answer.as_bytes());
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
    harness::git(variables)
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
            "one name more than once, and one line twice",
            "http://127.0.0.1:{port}/a.git",
            "[http]\nextraHeader = X-Same: 1\nextraHeader = X-Same: 2\nextraHeader = X-Same: 1\nextraHeader = X-Other: 1\n",
            &["X-Same: 1", "X-Same: 2", "X-Same: 1", "X-Other: 1"],
        ),
        (
            "a name without a value is not sent",
            "http://127.0.0.1:{port}/a.git",
            "[http]\nextraHeader = \"X-None: \"\nextraHeader = X-One: 1\n",
            &["X-One: 1"],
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

/// A store with one sign-in, for every server.
#[derive(Debug)]
struct Saved;

impl CredentialStore for Saved {
    fn find(&self, _: &str) -> Result<Option<StoredCredential>, String> {
        Ok(Some(StoredCredential { username: "alice".to_string(), secret: "saved".to_string() }))
    }

    fn names(&self, _: &str) -> Result<Vec<(String, String)>, String> {
        Ok(Vec::new())
    }

    fn read(&self, _: &str, _: &str) -> Result<Option<StoredCredential>, String> {
        Ok(None)
    }
}

/// An `Authorization` header the person set is what the server gets, also after it refused it: Git sends no saved sign-in in
/// its place or beside it. Failures say which header it was, never what is in it. For two headers of this name an `EVIDENCE|` line
/// says what arrived and what the engine said: whether WinHTTP sends both is only known from a run on Windows.
#[test]
fn an_authorization_header_of_the_settings_is_sent_alone() {
    gated!();
    let scratch = Scratch::new("http_authorization");
    let (first, second) = ("Authorization: Bearer made-up-one", "Authorization: Bearer made-up-two");
    let shown = |line: &String| match line.as_str() {
        line if line == first => "the first",
        line if line == second => "the second",
        line if line.to_lowercase().starts_with("authorization: basic ") => "a sign-in",
        _ => "another",
    };
    let one = format!("[http]\nextraHeader = {first}\n");
    let two = format!("{one}extraHeader = {second}\n");
    let refusal = "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"r\"";
    let mut failures = Vec::new();
    for (index, (status, user, settings, expected)) in [
        ("404 Not Found", "", &one, &["the first"][..]),
        ("404 Not Found", "", &two, &["the first", "the second"]),
        (refusal, "", &one, &["the first"]),
        (refusal, "alice:in-the-address@", &one, &["the first"]),
        (refusal, "alice:in-the-address@", &two, &["the first", "the second"]),
    ]
    .into_iter()
    .enumerate()
    {
        for side in ["git", "ours"] {
            let (port, seen) = listener_with(status, "authorization:");
            let address = format!("http://{user}127.0.0.1:{port}/a.git");
            let work = repository(&scratch, &format!("{side}-{index}"), &address, settings);
            let mut said = String::new();
            if side == "git" {
                let helper = "credential.helper=!f() { echo username=alice; echo password=saved; }; f";
                let (reached, _) = harness::try_git(&work, &["-c", helper, "fetch"]);
                assert!(!reached);
            } else {
                let git = engine(&[]);
                git.set_credential_store(Arc::new(Saved));
                said = format!("{:#}", git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err());
            }
            let requests = seen.lock().unwrap().clone();
            let got: Vec<Vec<&str>> = requests.iter().map(|request| request.iter().map(shown).collect()).collect();
            let secret = ["made-up", "saved", "in-the-address"].iter().any(|secret| said.contains(secret));
            if side == "ours" && expected.len() > 1 {
                let said = if secret { "(not shown: it holds a secret)" } else { said.trim() };
                let (system, said) = (std::env::consts::OS, said.replace(['\r', '\n'], " "));
                let line = format!("EVIDENCE|two Authorization headers|{system}|case {index}|got {got:?}|{said}\n");
                // (`println!` is kept for failed tests only; see `harness::enabled`)
                let _ = std::io::stderr().write_all(line.as_bytes());
            }
            // (WinHTTP can't send two: they are refused before anything is sent)
            if cfg!(windows) && side == "ours" && expected.len() > 1 {
                if !got.is_empty() || !said.contains("http.extraHeader sets more than one Authorization header") {
                    failures.push(format!("case {index}: not refused before anything was sent: {got:?}"));
                }
                assert!(!secret, "case {index}");
                continue;
            }
            if got.is_empty() {
                failures.push(format!("case {index}: nothing reached the server ({side})"));
            }
            if got.iter().any(|request| request != expected) {
                failures.push(format!("case {index}, {side}: {got:?} in place of {expected:?} each time"));
            }
            assert!(!secret, "case {index}");
            if side == "ours" && status == refusal && !said.contains("http.extraHeader") {
                failures.push(format!("case {index}: the message does not name the setting: {said}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Each request a server got: the method, what was asked for, and whether the person's `Authorization` came with it.
type Asked = Arc<Mutex<Vec<(String, bool)>>>;

/// A server that has one branch, or that sends a request which starts with a `moved` word on to that address.
fn repository_server(moved: Option<(&'static str, String)>) -> (u16, Asked) {
    repository_server_that(moved, false)
}

/// The same; one that `asks_first` wants a sign-in with every request before it does anything else.
fn repository_server_that(moved: Option<(&'static str, String)>, asks_first: bool) -> (u16, Asked) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = Asked::default();
    let kept = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let head: Vec<String> =
                reader.by_ref().lines().map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
            let Some(first) = head.first() else { continue };
            let length =
                head.iter().find_map(|line| line.to_lowercase().strip_prefix("content-length: ")?.parse().ok());
            let _ = reader.read_exact(&mut vec![0; length.unwrap_or(0)]);
            let what = first.trim_end_matches(" HTTP/1.1").to_string();
            let with_it = head.iter().any(|line| line.to_lowercase().starts_with("authorization:"));
            kept.lock().unwrap().push((what.split('?').next().unwrap().to_string(), with_it));
            let place = what.split(' ').nth(1).unwrap_or_default().to_string();
            let (status, more, body) = match &moved {
                _ if asks_first && !with_it => {
                    ("401 Unauthorized", "WWW-Authenticate: Basic realm=\"r\"\r\n".to_string(), String::new())
                }
                Some((method, to)) if what.starts_with(method) => {
                    let target = if to == "/" { format!("/moved{place}") } else { format!("{to}{place}") };
                    let target = target.replace("{port}", &port.to_string());
                    if place.starts_with("/moved") {
                        answer(&what)
                    } else {
                        ("307 Moved", format!("Location: {target}\r\n"), String::new())
                    }
                }
                _ => answer(&what),
            };
            let head =
                format!("HTTP/1.1 {status}\r\n{more}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all((head + &body).as_bytes());
        }
    });
    (port, asked)
}

/// The list of references for a GET, and nothing (404) for a POST.
fn answer(what: &str) -> (&'static str, String, String) {
    if !what.starts_with("GET ") {
        return ("404 Not Found", String::new(), String::new());
    }
    let line = |text: String| format!("{:04x}{text}", text.len() + 4);
    let reference = format!("{} refs/heads/main\0side-band-64k ofs-delta\n", "1".repeat(40));
    let body = format!("{}0000{}0000", line("# service=git-upload-pack\n".into()), line(reference));
    ("200 OK", "Content-Type: application/x-git-upload-pack-advertisement\r\n".into(), body)
}

/// A server that sends a request on to another one does not get the person's `Authorization` header carried there: the
/// engine asks the other server nothing at all. (Git asks it, without the header at first, and with the header from the next
/// request on, because the new address is the remote's from then on.) On the same server the header stays, as with Git.
#[test]
fn an_authorization_header_never_goes_to_another_server() {
    gated!();
    let scratch = Scratch::new("http_authorization_moved");
    let settings = "[http]\nextraHeader = Authorization: Bearer made-up\n";
    let get = |place: &str, with_it: bool| (format!("GET {place}/a.git/info/refs"), with_it);
    let post = |place: &str, with_it: bool| (format!("POST {place}/a.git/git-upload-pack"), with_it);
    for (index, (moved, same_server)) in
        [("GET", false), ("POST", false), ("GET", true), ("POST", true)].into_iter().enumerate()
    {
        for side in ["git", "fetch", "clone"] {
            let (other, other_asked) = repository_server(None);
            // (the sign-in in the new address is for the engine's refusal: it must not show it)
            let sign_in = if side == "git" { "" } else { "alice:hidden@" };
            let to = if same_server { "/".to_string() } else { format!("http://{sign_in}127.0.0.1:{other}") };
            let (port, asked) = repository_server(Some((moved, to)));
            let address = format!("http://127.0.0.1:{port}/a.git");
            let work = repository(&scratch, &format!("{side}-{index}"), &address, settings);
            let error = match side {
                "git" => {
                    assert!(!harness::try_git(&work, &["fetch"]).0);
                    None
                }
                "fetch" => {
                    let git = engine(&[]);
                    Some(git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err())
                }
                _ => {
                    // (a clone reads the settings of the person, here the file of this run; the tests run one by one)
                    let global = harness::init().root.join("home").join(".gitconfig");
                    let before = std::fs::read_to_string(&global).unwrap();
                    std::fs::write(&global, format!("{before}{settings}")).unwrap();
                    let target = scratch.path(&format!("cloned-{index}"));
                    let cloned = engine(&[]).clone_repository(&address, &target, &Cancel::new(), None);
                    std::fs::write(&global, before).unwrap();
                    Some(cloned.unwrap_err())
                }
            };
            let (here, there) = (asked.lock().unwrap().clone(), other_asked.lock().unwrap().clone());
            let case = format!("{moved}, {side}, the same server: {same_server}, {error:?}");
            match (moved, same_server) {
                ("GET", true) => {
                    assert_eq!(here, [get("", true), get("/moved", true), post("/moved", true)], "{case}");
                    assert_eq!(there, [], "{case}");
                }
                ("GET", false) => {
                    assert_eq!(here, [get("", true)], "{case}");
                    let gits = [get("", false), post("", true)];
                    assert_eq!(there, if side == "git" { &gits[..] } else { &[] }, "{case}");
                }
                _ => {
                    assert_eq!(here, [get("", true), post("", true)], "{case}");
                    assert_eq!(there, [], "{case}");
                }
            }
            let (error, ends_here) = if same_server { (None, error) } else { (error, None) };
            if let Some(error) = error {
                // (only the first request may be sent on at all: any other redirect ends the operation)
                match redirect_refused(&error) {
                    Some(refused) => assert!(refused.to.contains(&other.to_string()), "{case}"),
                    None => panic!("{case}: not refused by the address"),
                }
                let said = format!("{error:#} {error:?}");
                assert!(!said.contains("made-up") && !said.contains("hidden"), "{case}: a secret is shown");
            } else if let Some(error) = ends_here {
                assert!(redirect_refused(&error).is_none(), "{case}");
                assert!(moved != "POST" || format!("{error:#}").contains("unexpected redirect"), "{case}");
            }
        }
    }
}

/// Another scheme is another server, too: a fetch whose second request is sent on to https of the same host and port ends with
/// the refusal that names that address.
#[test]
fn a_fetch_sent_on_to_another_scheme_of_its_server_is_refused_by_the_address() {
    gated!();
    let scratch = Scratch::new("http_scheme_moved");
    for moved in ["GET", "POST"] {
        let (port, asked) = repository_server(Some((moved, "https://127.0.0.1:{port}".to_string())));
        let work = repository(&scratch, moved, &format!("http://127.0.0.1:{port}/a.git"), "");
        let git = engine(&[]);
        let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
        let refused = redirect_refused(&error).unwrap_or_else(|| panic!("{moved}: {error:#}"));
        assert!(refused.to.starts_with(&format!("https://127.0.0.1:{port}/")), "{moved}: {refused:?}");
        assert_eq!(asked.lock().unwrap().len(), if moved == "GET" { 1 } else { 2 }, "{moved}");
    }
}

/// A line that is no header, or one that names a header the engine makes itself, is refused by the setting's name before
/// anything is sent. What is in it is not shown: it may be a token with a typing error before it.
#[test]
fn an_extra_header_that_cannot_be_sent_is_refused_without_showing_it() {
    gated!();
    let scratch = Scratch::new("http_header_refused");
    for (index, line) in [
        "Authorization Bearer made-up",
        ": made-up",
        "user-agent: made-up",
        "Host: made-up",
        "Content: made-up",
        "X-Semicolon;",
    ]
    .iter()
    .enumerate()
    {
        let (port, seen) = listener();
        let address = format!("http://127.0.0.1:{port}/a.git");
        let work =
            repository(&scratch, &format!("ours-{index}"), &address, &format!("[http]\nextraHeader = \"{line}\"\n"));
        let git = engine(&[]);
        let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
        assert!(!format!("{error:#} {error:?}").contains("made-up"), "case {index} shows what is in the header");
        assert_eq!(
            network_refused(&error).map(|refused| refused.setting.as_str()),
            Some("http.extraHeader"),
            "case {index}"
        );
        assert!(seen.lock().unwrap().is_empty(), "case {index}: something was sent");
    }
}

/// The name of the tests' own server, where a row does not depend on it. A server that listens on IPv4 only is asked under
/// `localhost` too, but Windows tries IPv6 first and waits for that on every connection.
const OWN_HOST: &str = if cfg!(windows) { "127.0.0.1" } else { "localhost" };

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
            "[http \"https://alice@{host}:{port}\"]\nsslVerify = false\n",
            true,
        ),
    ];
    let mut failures = Vec::new();
    for (index, (name, settings, checked)) in cases.iter().enumerate() {
        let mut asked = Vec::new();
        // (`*` stands for one part of a name, so not for a number address)
        let host = if settings.contains('*') { "localhost" } else { OWN_HOST };
        for side in ["git", "ours"] {
            let arguments = ["--mode", "certswap", "--cert", &text(&cert), "--key", &text(&key)].map(String::from);
            let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
            let server: Server = harness::fixture(&format!("verify-{side}-{index}"), &arguments);
            let fill = |text: &str| {
                let port = server.port.to_string();
                let text = text.replace("{server}", &format!("https://{host}:{port}"));
                text.replace("{host}", host).replace("{port}", &port)
            };
            let address = format!("https://{host}:{}/a.git", server.port);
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

/// `GIT_SSL_NO_VERIFY` turns the check off for Git whatever its value says, also `false` and an empty one. The engine refuses
/// the variable, and with an empty one it checks.
#[test]
fn the_variable_that_turns_the_check_off_counts_whatever_it_says() {
    gated!();
    let scratch = Scratch::new("http_no_verify");
    let (cert, key, _) = harness::certificate("http-settings");
    let (cert, key) = (cert.to_str().unwrap(), key.to_str().unwrap());
    for (index, value) in ["1", "0", "false", ""].into_iter().enumerate() {
        let fixture = |side: &str| {
            harness::fixture(
                &format!("no-verify-{side}-{index}"),
                &["--mode", "certswap", "--cert", cert, "--key", key],
            )
        };
        let place = |side: &str, server: &Server| {
            repository(&scratch, &format!("{side}-{index}"), &format!("https://{OWN_HOST}:{}/a.git", server.port), "")
        };
        let server = fixture("git");
        let mut command = harness::oracle_command(&place("git", &server));
        command.args(["-c", "credential.helper=", "fetch"]).env("GIT_SSL_NO_VERIFY", value).output().unwrap();
        let is_off = !requests(&server).is_empty();
        println!("EVIDENCE|GIT_SSL_NO_VERIFY|{value:?}|Git asks without a check: {is_off}");
        assert!(is_off, "{value:?}: what Git does");
        let server = fixture("ours");
        let git = engine(&[("GIT_SSL_NO_VERIFY", value)]);
        let error = git.fetch(&git.open(&place("ours", &server)).unwrap(), &Cancel::new(), None).unwrap_err();
        assert!(requests(&server).is_empty(), "{value:?}: a request was sent: {error:#}");
        let refused = network_refused(&error).is_some_and(|refused| refused.setting == "GIT_SSL_NO_VERIFY");
        assert_eq!(
            (refused, untrusted_certificate(&error).is_some()),
            (!value.is_empty(), value.is_empty()),
            "{value:?}: {error:#}"
        );
    }
}

/// What the refusal of `http.sslCAInfo` advises for a server's own self-signed certificate, which most often says that it is
/// an authority too: without the setting the certificate is shown, and once the person trusts it the server is asked.
#[test]
fn a_self_signed_certificate_is_shown_once_the_setting_for_it_is_gone() {
    gated!();
    let scratch = Scratch::new("http_self_signed");
    let (cert, key) = harness::self_signed_certificate("http-self-signed");
    let (cert_text, key) = (cert.to_str().unwrap().replace('\\', "/"), key.to_str().unwrap());
    let server = harness::fixture("self-signed", &["--mode", "certswap", "--cert", &cert_text, "--key", key]);
    // (by its name on every system, as people's servers are asked: Windows sends a name along and compares it)
    let address = format!("https://localhost:{}/a.git", server.port);
    let work = repository(&scratch, "work", &address, &format!("[http]\nsslCAInfo = \"{cert_text}\"\n"));
    let git = engine(&[]);
    let fetch = || git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
    let error = fetch();
    let refused = network_refused(&error).unwrap_or_else(|| panic!("{error:#}"));
    assert!(
        refused.message.contains(&cert_text) && refused.message.contains("shows the certificate"),
        "{}",
        refused.message
    );
    run_git(&work, &["config", "--unset", "http.sslCAInfo"]);
    let error = fetch();
    let shown = untrusted_certificate(&error).unwrap_or_else(|| panic!("not asked about: {error:#}"));
    assert_eq!(shown.der, harness::der_of(&cert));
    assert!(requests(&server).is_empty());
    git.trust_certificate(&shown.host, shown.port, &shown.der);
    let error = fetch();
    assert!(untrusted_certificate(&error).is_none() && !requests(&server).is_empty(), "{error:#}");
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
