//! On which connection a push goes out over http and https. What is pushed is sent once only, and a connection that was idle may
//! be closed already without anybody having seen it, so a push used to get a new one always; with a server 60 ms away that cost
//! it a round trip over http and two over https. It goes out on the connection now that the list of references has just come on,
//! when that was at most a second ago and a look at the connection shows neither its end nor waiting bytes.
//!
//! Gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, on 127.0.0.1 only, like `native_transport.rs`. On Windows WinHTTP is another
//! client and looks after its connections itself, so what is said about connections, and the order of the requests, is tested on
//! the others only (`EVIDENCE` lines show it). How a push ends, and that a server never takes it twice, is the same on all.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{PASSWORD, Scratch, Server, USER, copy_all, init, made_once, run_git, serial, side_by_side};
use sgd_core::{Cancel, Git, PushEnd, push_unsure};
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

#[path = "native_push_connection/answers.rs"]
mod answers;
#[path = "native_push_connection/at_its_end.rs"]
mod at_its_end;
#[cfg(not(windows))]
#[path = "native_push_connection/closes.rs"]
mod closes;
#[path = "native_push_connection/cut_off.rs"]
mod cut_off;
#[path = "native_push_connection/kinds.rs"]
mod kinds;
#[path = "native_push_connection/last_part.rs"]
mod last_part;
#[cfg(not(windows))]
#[path = "native_push_connection/once_more.rs"]
mod once_more;
#[path = "native_push_connection/one_connection.rs"]
mod one_connection;
#[path = "native_push_connection/refused.rs"]
mod refused;
#[path = "native_push_connection/sign_in.rs"]
mod sign_in;

/// A server with `options`, over http or https, a repository on it that has one commit, and one here that has one more.
struct Place {
    server: Server,
    _scratch: Scratch,
    bare: PathBuf,
    work: PathBuf,
    git: Git,
}

impl Place {
    fn new(name: &str, secure: bool, options: &[&str]) -> Place {
        Place::from(&Place::made(), name, secure, options)
    }

    /// What every place begins with: made once, and copied.
    fn made() -> PathBuf {
        made_once("place", |folder| {
            let made = Scratch::new("place_made");
            let work = made.work("work");
            run_git(folder, &["init", "--quiet", "--bare", "--initial-branch=main", "a.git"]);
            run_git(&work, &["push", "--quiet", folder.join("a.git").to_str().unwrap(), "main"]);
            harness::commit(&work, "new.txt", "new", "to push");
            copy_all(&work, &folder.join("work"));
        })
    }

    /// With copies of the `a.git` and the `work` in `made`. Rows run beside each other, so each has folders of its own.
    fn from(made: &Path, name: &str, secure: bool, options: &[&str]) -> Place {
        static NUMBER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let number = NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("{name}-{}-{number}", if secure { "https" } else { "http" });
        let scratch = Scratch::new(&name);
        let tls = init().root.join("tls");
        let (cert, key) = (tls.join("cert.pem"), tls.join("key.pem"));
        let mut all = options.to_vec();
        if secure {
            all.extend(["--tls-cert", cert.to_str().unwrap(), "--tls-key", key.to_str().unwrap()]);
        }
        let server = harness::backend(&name, &all);
        let (bare, work) = (server.root.join("a.git"), scratch.path("work"));
        copy_all(&made.join("a.git"), &bare);
        copy_all(&made.join("work"), &work);
        let scheme = if secure { "https" } else { "http" };
        run_git(&work, &["remote", "add", "origin", &format!("{scheme}://127.0.0.1:{}/a.git", server.port)]);
        let git = harness::git(harness::engine_variables());
        if secure {
            git.trust_certificate("127.0.0.1", server.port, &harness::der_of(&cert));
        }
        Place { server, _scratch: scratch, bare, work, git }
    }

    #[cfg(not(windows))]
    /// A pre-push hook that takes `seconds`: it runs between the list and the push.
    fn slow_hook(self, seconds: &str) -> Place {
        harness::write_hook(
            &self.work.join(".git"),
            "pre-push",
            &format!("#!/bin/sh\ncat > /dev/null\nsleep {seconds}\n"),
        );
        self
    }

    fn push(&self) -> anyhow::Result<()> {
        let location = self.git.open(&self.work).unwrap();
        self.git.push_with_progress(&location, "main", Some("origin"), None, &Cancel::new(), None)
    }

    fn arrived(&self) -> bool {
        let taken = self.sent().iter().filter(|sent| sent.is_taken()).count();
        assert!(taken <= 1, "the server took the push {taken} times: {:?}", self.sent());
        run_git(&self.bare, &["rev-parse", "main"]) == run_git(&self.work, &["rev-parse", "main"])
    }

    fn posts(&self) -> usize {
        self.served().iter().filter(|line| line.ends_with("POST")).count()
    }

    /// The requests so far, each with the number of its connection: `0 GET`, `0 POST`.
    fn served(&self) -> Vec<String> {
        served(&self.server.log)
    }
}

fn served(log: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(format!("{}.served", log.display())).unwrap_or_default();
    let mut ports = Vec::new();
    text.lines()
        .map(|line| {
            let (port, method) = line.split_once(' ').unwrap();
            let known = ports.iter().position(|other| *other == port).unwrap_or_else(|| {
                ports.push(port);
                ports.len() - 1
            });
            format!("{known} {method}")
        })
        .collect()
}

#[cfg(not(windows))]
const SAME: [&str; 2] = ["0 GET", "0 POST"];
#[cfg(not(windows))]
const NEW: [&str; 2] = ["0 GET", "1 POST"];

#[cfg(not(windows))]
/// Pushes to servers of this kind until one push went out on the list's connection: on a busy machine more than a second can
/// pass before it, and then a new connection is right. The other pushes have to be that.
fn goes_out_on_the_same_connection(make: impl Fn(usize) -> Place) {
    for round in 0..5 {
        let place = make(round);
        place.push().unwrap_or_else(|error| panic!("{error:#}"));
        assert!(place.arrived());
        let served = place.served();
        if served == SAME {
            return;
        }
        assert_eq!(served, NEW);
    }
    panic!("five pushes, and each opened a connection of its own");
}

#[cfg(not(windows))]
#[test]
fn a_push_goes_out_on_the_connection_the_list_came_on() {
    gated!();
    for secure in [false, true] {
        goes_out_on_the_same_connection(|round| Place::new(&format!("pc-plain-{round}"), secure, &[]));
        // the server would close it soon, and after a pause that is shorter than a second
        goes_out_on_the_same_connection(|round| {
            Place::new(&format!("pc-pause-{round}"), secure, &["--idle-ms", "900"]).slow_hook("0.2")
        });
    }
}

/// The end of the connection is there to be seen, or it was idle too long, or the answer did not allow another request, or
/// something waits on it: the push goes out once, on a new connection, and arrives.
#[cfg(not(windows))]
#[test]
fn a_push_opens_a_connection_when_the_one_before_is_in_doubt() {
    gated!();
    for secure in [false, true] {
        for (name, options, hook) in [
            ("closed-after-50-ms", &["--idle-ms", "50"][..], "0.4"),
            ("closed-after-900-ms", &["--idle-ms", "900"], "0.97"),
            ("open-for-longer", &[], "1.2"),
            ("not-to-be-used-again", &["--say-close"], "0"),
            ("an-older-server", &["--http-1-0"], "0"),
            ("bytes-that-wait", &["--stray"], "0.4"),
        ] {
            let place = Place::new(&format!("pc-{name}"), secure, options).slow_hook(hook);
            place.push().unwrap_or_else(|error| panic!("{name}, https {secure}: {error:#}"));
            assert!(place.arrived(), "{name}");
            assert_eq!(place.served(), NEW, "{name}, https {secure}");
        }
    }
}

/// The server closes the connection right after the list and does not say so. Seen in time: a new connection. Not seen in time:
/// the server's list shows that nothing arrived, and the push goes once more (`once_more`).
#[test]
fn a_connection_that_ends_with_the_list_never_leads_to_a_second_push() {
    gated!();
    let rows: Vec<_> = (0..10).flat_map(|round| [(false, round), (true, round)]).collect();
    side_by_side(&rows, |&(secure, round)| {
        let place = Place::new(&format!("pc-at-once-{round}"), secure, &["--idle-ms", "0"]);
        let pushed = place.push();
        // (WinHTTP may send the head of a request again by itself, and never what comes after it)
        let as_wanted = |posts: usize| cfg!(windows) || place.posts() == posts;
        match pushed {
            Ok(()) => assert!(as_wanted(1) && place.arrived(), "{:?}", place.served()),
            Err(error) => {
                assert!(cfg!(windows) && !place.arrived(), "{error:#}: {:?}", place.served());
                println!("not seen in time, https {secure}: unsure {}: {error:#}", push_unsure(&error).is_some());
            }
        }
    });
}

/// The server took the push and the connection ended without an answer, and it got the push once. On a connection of its own the
/// person is told that it is not known; on the list's, which may have ended before the push came, the server's list says it.
#[test]
fn a_push_without_an_answer_is_unsure_and_is_not_sent_again() {
    gated!();
    for secure in [false, true] {
        for hook in ["0", "1.2"] {
            let place = Place::new(&format!("pc-dropped-{hook}"), secure, &["--drop-push"]);
            #[cfg(not(windows))]
            let place = place.slow_hook(hook);
            let pushed = place.push();
            assert!(place.arrived(), "this server gave it to Git");
            if cfg!(not(windows)) && place.served()[1] == "0 POST" {
                assert!(pushed.is_ok(), "{pushed:?}");
            } else {
                let error = pushed.unwrap_err();
                let unsure = push_unsure(&error).unwrap_or_else(|| panic!("{error:#}"));
                assert!(matches!(unsure.end, PushEnd::Interrupted(_)), "{unsure:?}");
            }
            // (WinHTTP's client asks with the small request whether a sign-in was wanted, as there was none, and once more when that one
            // gets no answer either, as here: `cut_off`)
            let small = place.story().split(", ").filter(|one| one.starts_with("ask")).count();
            assert!(small == 0 || (cfg!(windows) && small <= 2), "{:?}", place.served());
            assert_eq!(place.posts() - small, 1, "{:?}", place.served());
        }
    }
}

/// Through a proxy: the request itself (http), where the connection is the one to the proxy, and a tunnel (https).
#[cfg(not(windows))]
#[test]
fn a_push_through_a_proxy_keeps_the_connection_too() {
    gated!();
    for (kind, options) in [("keep", &["--keep-alive"][..]), ("close", &[]), ("silent", &["--close-silently"])] {
        let mut options = options.to_vec();
        options.push("--log-heads");
        let proxy = harness::proxy(&format!("pc-{kind}"), &options);
        let through = |secure: bool, round: usize| {
            let place = Place::new(&format!("pc-proxy-{kind}-{round}"), secure, &[]);
            run_git(&place.work, &["config", "http.proxy", &format!("http://127.0.0.1:{}", proxy.port)]);
            place
        };
        // (a tunnel is one connection from end to end, whatever the proxy does with requests)
        goes_out_on_the_same_connection(|round| through(true, round));

        let mut kept = false;
        for round in 0..5 {
            let before = at_the_proxy(&proxy).len();
            let place = through(false, round);
            let pushed = place.push();
            let requests = at_the_proxy(&proxy)[before..].to_vec();
            assert_eq!(requests.iter().filter(|(_, method)| method == "POST").count(), 1, "{kind}: {requests:?}");
            pushed.unwrap_or_else(|error| panic!("{kind}: {error:#}"));
            assert!(place.arrived(), "{kind}");
            kept |= requests[0].0 == requests[requests.len() - 1].0;
        }
        assert_eq!(kept, kind == "keep", "{kind}");
    }
}

/// The requests a proxy got: the number of the connection, and the method.
fn at_the_proxy(proxy: &Server) -> Vec<(String, String)> {
    let text = std::fs::read_to_string(format!("{}.heads", proxy.log.display())).unwrap_or_default();
    let parts = |line: &str| line.trim_start_matches("[\"").split("\", \"").map(String::from).collect::<Vec<_>>();
    text.lines().map(parts).map(|p| (p[0].clone(), p[1].split(' ').next().unwrap().to_string())).collect()
}

/// A 403 to the push is a refusal: it may not say that the push may have arrived. A 500 leaves that open. And: the list needs
/// the sign-in, and the push goes with it. (Asked for a sign-in only at the push: `sign_in`.)
#[test]
fn a_status_that_refuses_the_push_is_a_refusal() {
    gated!();
    for secure in [false, true] {
        for (name, options, says) in
            [("forbidden", &["--push-status", "403"], Some("HTTP 403")), ("broken", &["--push-status", "500"], None)]
        {
            let place = Place::new(&format!("pc-{name}"), secure, options);
            let error = place.push().unwrap_err();
            let said = format!("{error:#}");
            match says {
                Some(status) => {
                    assert!(said.contains("refused the push") && said.contains(status), "{name}: {said}");
                    assert!(push_unsure(&error).is_none() && !said.contains("may have"), "{name}: {said}");
                }
                None => assert!(push_unsure(&error).is_some(), "{name}: {said}"),
            }
            assert!(!place.arrived(), "{name}");
            assert_eq!(place.posts(), 1, "{name}: {:?}", place.served());
        }
        #[cfg(not(windows))]
        goes_out_with_a_sign_in(secure);
    }
}

#[cfg(not(windows))]
fn goes_out_with_a_sign_in(secure: bool) {
    for round in 0..5 {
        let place = Place::new(&format!("pc-signed-{round}"), secure, &["--user", USER, "--password", PASSWORD]);
        let address = run_git(&place.work, &["remote", "get-url", "origin"]);
        place.git.set_session_credential(&address, USER, PASSWORD);
        place.push().unwrap_or_else(|error| panic!("{error:#}"));
        assert!(place.arrived());
        let served = place.served();
        println!("signed, https {secure}: {served:?}");
        let last = &served[served.len() - 2..];
        if last[0].split(' ').next() == last[1].split(' ').next() {
            assert!(last[0].ends_with("GET") && last[1].ends_with("POST"));
            return;
        }
    }
    panic!("five pushes, and each opened a connection of its own");
}

/// A connection the server has reset can't be closed the way TLS wants it. That must not take the place of what went wrong
/// before: a certificate nobody trusts has to stay a question, and a 403 a 403. (Which comes first, the close or the reset, is
/// up to the machine, so each is tried often.)
#[cfg(not(windows))]
#[test]
fn closing_a_connection_does_not_replace_what_went_wrong() {
    gated!();
    let place = |reset: &str, round: usize| Place::new(&format!("pc-reset-{reset}-{round}"), true, &["--reset", reset]);
    let fetch = |git: &Git, place: &Place| {
        let location = git.open(&place.work).unwrap();
        git.fetch(&location, &Cancel::new(), None).unwrap_err()
    };
    let all = std::sync::Mutex::new(Vec::new());
    side_by_side(&Vec::from_iter(0..30), |&round| {
        let mut wrong = Vec::new();
        // (an engine that was not told to trust the certificate)
        let at_once = place("connection", round);
        let error = fetch(&harness::git(harness::engine_variables()), &at_once);
        if sgd_core::untrusted_certificate(&error).is_none() {
            wrong.push(format!("certificate: {error:#}"));
        }
        let answered = place("answer", round);
        let error = fetch(&answered.git, &answered);
        if !format!("{error:#}").contains("403") {
            wrong.push(format!("403: {error:#}"));
        }
        let asked = place("request", round);
        let said = format!("{:#}", fetch(&asked.git, &asked));
        if round == 0 {
            println!("reset before the answer: {said}");
        }
        if said.contains("Broken pipe") || said.contains("unknown error") {
            wrong.push(format!("no answer: {said}"));
        }
        all.lock().unwrap().extend(wrong);
    });
    let wrong = all.into_inner().unwrap();
    assert!(wrong.is_empty(), "{} of 90:\n{}", wrong.len(), wrong.join("\n"));
}
