//! A server, or a proxy in front of it, may show its list of references to everybody and ask for a sign-in only when objects
//! are asked for. Git answers there with the sign-in it knows, and asks the person when it knows none. (A push to such a server
//! is in `native_push_connection/sign_in.rs`.)

use super::*;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use harness::{PASSWORD, USER, side_by_side, try_git};
use sgd_core::{is_cancelled, redirect_refused};
use std::time::{Duration, Instant};

const WRONG: &str = "not-the-password";

/// Where the sign-in is known from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Known {
    /// Typed in this session. Git has a credential helper of the test's own instead, as for the next.
    Session,
    /// In the system's store: a stand-in here.
    Saved,
    /// In the remote's address, with the password.
    Address,
}

#[derive(Clone, Copy, Debug)]
struct Row {
    operation: &'static str,
    secure: bool,
}

const ROWS: [Row; 4] = [
    Row { operation: "fetch", secure: false },
    Row { operation: "fetch", secure: true },
    Row { operation: "clone", secure: false },
    Row { operation: "clone", secure: true },
];

struct Place {
    scratch: Scratch,
    server: Server,
    row: Row,
    /// The commit the server has.
    commit: String,
}

impl Place {
    /// `options` beside the account, which the server asks for.
    fn new(name: &str, row: Row, options: &[&str]) -> Place {
        let name = format!("objects-{name}-{}-{}", row.operation, row.secure);
        let scratch = Scratch::new(&name.replace('-', "_"));
        let tls = init().root.join("tls");
        let (cert, key) = (tls.join("cert.pem"), tls.join("key.pem"));
        let mut all = vec!["--user", USER, "--password", PASSWORD];
        all.extend(options);
        if row.secure {
            all.extend(["--tls-cert", cert.to_str().unwrap(), "--tls-key", key.to_str().unwrap()]);
        }
        let server = served(&scratch, &name, &all);
        let commit = run_git(&scratch.path(&format!("seed-{name}")), &["rev-parse", "main"]);
        scratch.work("work");
        Place { scratch, server, row, commit }
    }

    fn service(&self) -> String {
        format!("{}://127.0.0.1:{}", if self.row.secure { "https" } else { "http" }, self.server.port)
    }

    fn address(&self) -> String {
        format!("{}/a.git", self.service())
    }

    fn engine(&self, store: &Arc<Store>) -> Git {
        let git = engine(store);
        git.trust_certificate("127.0.0.1", self.server.port, &harness::der_of(&init().root.join("tls/cert.pem")));
        git
    }

    fn run(&self, git: &Git, address: &str) -> anyhow::Result<()> {
        if self.row.operation == "clone" {
            return git.clone_repository(address, &self.scratch.path("copy"), &Cancel::new(), None).map(drop);
        }
        let work = self.remote(address);
        let location = git.open(&work)?;
        git.fetch(&location, &Cancel::new(), None)
    }

    fn run_git(&self, settings: &[&str], address: &str) -> (bool, String) {
        let work = self.remote(address);
        let copy = self.scratch.path("copy");
        let mut args = vec!["-c", "protocol.version=0", "-c", "http.sslVerify=false"];
        args.extend(settings.iter().flat_map(|setting| ["-c", setting]));
        if self.row.operation == "clone" {
            args.extend(["clone", address, copy.to_str().unwrap()]);
        } else {
            args.extend(["fetch", "origin"]);
        }
        try_git(&work, &args)
    }

    /// The repository that fetches, with `address` as its remote.
    fn remote(&self, address: &str) -> PathBuf {
        let work = self.scratch.path("work");
        run_git(&work, &["config", "remote.origin.url", address]);
        run_git(&work, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
        work
    }

    fn arrived(&self) -> bool {
        let folder = self.scratch.path(if self.row.operation == "clone" { "copy" } else { "work" });
        folder.exists() && try_git(&folder, &["rev-parse", "refs/remotes/origin/main"]) == (true, self.commit.clone())
    }

    /// Each request: the method, the status, and whether it had a sign-in.
    fn story(&self) -> Vec<String> {
        let text = std::fs::read_to_string(&self.server.log).unwrap_or_default();
        let part = |line: &str| {
            let parts: Vec<_> = line.split(' ').collect();
            format!("{} {} {}", parts[0], parts[2], parts[3])
        };
        text.lines().map(part).collect()
    }

    /// The method of each request, answered or not.
    fn served(&self) -> Vec<String> {
        let text = std::fs::read_to_string(format!("{}.served", self.server.log.display())).unwrap_or_default();
        text.lines().map(|line| line.split(' ').nth(1).unwrap().to_string()).collect()
    }

    /// An engine that has the account of the test from the stand-in store, for this server only.
    fn signed_in(&self) -> Git {
        self.engine(&Store::with(&[(&self.service(), USER, PASSWORD)]))
    }

    fn arrives(&self, git: &Git, address: &str, what: &str) {
        self.run(git, address).unwrap_or_else(|error| panic!("{what}: {error:#}: {:?}", self.served()));
        assert!(self.arrived(), "{what}");
    }
}

/// For Git: a helper that knows the account of the test, for every server.
fn helper() -> String {
    format!("credential.helper=!f() {{ echo username={USER}; echo password={PASSWORD}; }}; f")
}

#[test]
fn a_known_sign_in_answers_a_question_that_comes_with_the_objects() {
    gated!();
    // (a clone takes no address with a password, by design)
    let rows: Vec<_> = [Known::Session, Known::Saved, Known::Address]
        .into_iter()
        .flat_map(|known| ROWS.map(|row| (known, row)))
        .filter(|(known, row)| *known != Known::Address || row.operation == "fetch")
        .collect();
    side_by_side(&rows, |&(known, row)| {
        let what = format!("{known:?}, {row:?}");
        let signed = |place: &Place| place.address().replace("://", &format!("://{USER}:{PASSWORD}@"));

        let theirs = Place::new(&format!("{known:?}-git"), row, &["--open-list"]);
        let (worked, said) = if known == Known::Address {
            theirs.run_git(&[], &signed(&theirs))
        } else {
            theirs.run_git(&[&helper()], &theirs.address())
        };
        assert!(worked && theirs.arrived(), "{what}: Git: {said}");

        let ours = Place::new(&format!("{known:?}-engine"), row, &["--open-list"]);
        let git = if known == Known::Saved { ours.signed_in() } else { ours.engine(&Store::with(&[])) };
        if known == Known::Session {
            git.set_session_credential(&ours.address(), USER, PASSWORD);
        }
        let address = if known == Known::Address { signed(&ours) } else { ours.address() };
        let ended = ours.run(&git, &address).map_err(|error| format!("{error:#}"));
        println!("{what}:\n  Git    {:?}\n  engine {:?} {ended:?}", theirs.story(), ours.story());
        assert!(ended.is_ok() && ours.arrived(), "{what}: {ended:?}");
        assert_eq!(ours.story(), theirs.story(), "{what}");
    });
}

/// None is known, or a wrong one: the person is asked as by a server that asks at the list, and the answer is used. A clone
/// leaves nothing, or the empty folder that was there.
#[test]
fn the_person_is_asked_as_for_the_list() {
    gated!();
    side_by_side(&ROWS, |&row| {
        for wrong in [false, true] {
            let what = format!("wrong {wrong}, {row:?}");
            let asked = |name: &str, options: &[&str]| {
                let place = Place::new(&format!("{name}-{wrong}"), row, options);
                let git = place.engine(&Store::with(&[]));
                if wrong {
                    git.set_session_credential(&place.address(), USER, WRONG);
                    if row.operation == "clone" {
                        std::fs::create_dir(place.scratch.path("copy")).unwrap();
                    }
                }
                let error = place.run(&git, &place.address()).unwrap_err();
                let copy = place.scratch.path("copy");
                assert!(!place.arrived(), "{what}");
                assert_eq!(copy.exists(), wrong && row.operation == "clone", "{what}: {name}");
                assert!(!copy.exists() || copy.read_dir().unwrap().next().is_none(), "{what}: {name}");
                let need = needs_sign_in(&error).unwrap_or_else(|| panic!("{what}: not a question: {error:#}")).clone();
                let question = format!("{need:?}").replace(&place.server.port.to_string(), "PORT");
                println!("{what}: {name}: {:?} {question}", place.story());
                (place, git, need, question)
            };
            let at_the_list = asked("list", &[]);
            let (place, git, need, question) = asked("post", &["--open-list"]);
            assert_eq!(question, at_the_list.3, "{what}");
            let reason = if wrong { SignInReason::Rejected } else { SignInReason::NothingStored };
            assert_eq!(need.reason, reason, "{what}");
            let mut wanted = vec!["GET 200 anon", "POST 401 anon"];
            if wrong {
                wanted.push("POST 401 auth");
            }
            assert_eq!(place.story(), wanted, "{what}");

            git.set_session_credential(&place.address(), USER, PASSWORD);
            place.run(&git, &place.address()).unwrap_or_else(|error| panic!("{what}: {error:#}"));
            assert!(place.arrived(), "{what}");
        }
    });
}

/// The list came from another address of the same server: that one is asked with the sign-in, as Git does. One of another
/// server is not followed (the app says so, a known difference), so no sign-in can get there; Git goes on there.
#[test]
fn a_server_that_a_redirect_leads_to_gets_only_its_own_sign_in() {
    gated!();
    let moved = ["--open-list", "--redirect-from", "/moved.git", "--redirect-to", "/a.git"];
    side_by_side(&ROWS, |&row| {
        let what = format!("{row:?}");
        let old = |place: &Place| format!("{}/moved.git", place.service());
        let theirs = Place::new("moved-git", row, &moved);
        let (worked, said) = theirs.run_git(&[&helper()], &old(&theirs));
        assert!(worked && theirs.arrived(), "{what}: Git: {said}");
        let ours = Place::new("moved-engine", row, &moved);
        ours.arrives(&ours.signed_in(), &old(&ours), &what);
        println!("{what}:\n  Git    {:?}\n  engine {:?}", theirs.story(), ours.story());
        assert_eq!(ours.story(), theirs.story(), "{what}");

        let elsewhere = |name: &str| {
            let second = Place::new(&format!("second-{name}"), row, &["--open-list"]);
            let target = second.service();
            let options = ["--redirect-from", "/a.git", "--redirect-to", "/a.git", "--redirect-host", &target];
            (Place::new(&format!("first-{name}"), row, &options), second)
        };
        let (first, second) = elsewhere("git");
        let (worked, said) = first.run_git(&[&helper()], &first.address());
        assert!(worked, "{what}: Git: {said}");
        assert_eq!(second.story().last().unwrap(), "POST 200 auth", "{what}");
        let (first, second) = elsewhere("engine");
        let error = first.run(&first.signed_in(), &first.address()).unwrap_err();
        assert!(redirect_refused(&error).is_some(), "{what}: {error:#}");
        assert_eq!((first.served().len(), second.served().len()), (1, 0), "{what}");
    });
}

/// Fetches, with `header` for this server only (`http.<url>.extraHeader`).
fn with_header(name: &str, secure: bool, options: &[&str], header: &str) -> Place {
    let place = Place::new(name, Row { operation: "fetch", secure }, options);
    let key = format!("http.{}/.extraHeader", place.service());
    run_git(&place.scratch.path("work"), &["config", &key, header]);
    place
}

/// A header of the person's own for this server is in each of the requests, and once.
#[test]
fn an_own_header_goes_with_the_question_that_is_sent_again() {
    gated!();
    let own = |place: &Place| {
        let text = std::fs::read_to_string(format!("{}.own", place.server.log.display())).unwrap_or_default();
        text.lines().map(str::to_string).collect::<Vec<_>>()
    };
    for secure in [false, true] {
        let theirs = with_header("header-git", secure, &["--open-list"], "X-Own: 1");
        let (worked, said) = theirs.run_git(&[&helper()], &theirs.address());
        assert!(worked && theirs.arrived(), "https {secure}: Git: {said}");
        let ours = with_header("header-engine", secure, &["--open-list"], "X-Own: 1");
        ours.arrives(&ours.signed_in(), &ours.address(), "the engine");
        assert_eq!((own(&ours), ours.story()), (own(&theirs), theirs.story()), "https {secure}");
        assert_eq!(own(&ours), ["X-Own: 1"; 3], "https {secure}");
    }
}

/// The header is a sign-in: it is there from the first request on, and when it is refused, no other one goes in its place. That
/// is told as by a server that asks at the list.
#[test]
fn an_own_header_with_a_sign_in_is_the_only_one() {
    gated!();
    let encoded = |password: &str| STANDARD.encode(format!("{USER}:{password}"));
    let header = |password: &str| format!("Authorization: Basic {}", encoded(password));
    let (right, wrong) = (&header(PASSWORD), &header(WRONG));
    for secure in [false, true] {
        let theirs = with_header("own-git", secure, &["--open-list"], right);
        let (worked, said) = theirs.run_git(&[], &theirs.address());
        assert!(worked && theirs.arrived(), "https {secure}: Git: {said}");
        let ours = with_header("own-engine", secure, &["--open-list"], right);
        ours.arrives(&ours.signed_in(), &ours.address(), "the engine");
        assert_eq!(ours.story(), theirs.story(), "https {secure}");
        assert_eq!(ours.story(), ["GET 200 auth", "POST 200 auth"], "https {secure}");

        let refused = |name: &str, options: &[&str]| {
            let place = with_header(name, secure, options, wrong);
            let error = place.run(&place.signed_in(), &place.address()).unwrap_err();
            assert!(!place.arrived(), "https {secure}: {name}");
            let said = format!("{error:#} {:?}", needs_sign_in(&error));
            assert!(!said.contains(&encoded(WRONG)), "https {secure}: the header's value is told");
            (said.replace(&place.server.port.to_string(), "PORT"), place.story())
        };
        let (at_the_list, list_story) = refused("refused-list", &[]);
        let (said, story) = refused("refused-post", &["--open-list"]);
        let theirs = with_header("refused-git", secure, &["--open-list"], wrong);
        let (worked, git_said) = theirs.run_git(&[&helper()], &theirs.address());
        println!("https {secure}: Git {:?} {git_said}\n  engine {story:?} {said}", theirs.story());
        assert!(!worked, "https {secure}: Git gets through");
        assert_eq!(said, at_the_list, "https {secure}");
        assert_eq!(list_story, ["GET 401 auth"], "https {secure}");
        assert_eq!(story, ["GET 200 auth", "POST 401 auth"], "https {secure}");
    }
}

/// A proxy may ask only there, too (http: over https it is asked for the tunnel). Then the server may ask for its own.
/// (Windows goes to 127.0.0.1 without the proxy, so the server has a name here that the proxy alone knows.)
#[test]
fn a_proxy_that_asks_with_the_objects_gets_its_sign_in() {
    gated!();
    let auth = format!("basic:{USER}:{PASSWORD}");
    let options = ["--auth", auth.as_str(), "--open-list", "--asks-for", "git-upload-pack"];
    let rows: Vec<_> = [false, true]
        .into_iter()
        .flat_map(|server_asks| ["fetch", "clone"].map(|operation| (server_asks, Row { operation, secure: false })))
        .collect();
    side_by_side(&rows, |&(server_asks, row)| {
        let what = format!("{row:?}, the server asks {server_asks}");
        // (without the account the server asks for nothing)
        let place = |name: &str, password: &str| {
            let name = format!("proxy-{name}-{server_asks}");
            let place = Place::new(&name, row, if server_asks { &["--open-list"] } else { &["--user", ""] });
            let proxy = harness::proxy(&format!("{name}-{}", row.operation), &options);
            let proxy_address = format!("http://{USER}:{password}@127.0.0.1:{}", proxy.port);
            let address = format!("http://git.example.test:{}/a.git", place.server.port);
            (place, proxy, proxy_address, address)
        };
        let replies = |proxy: &Server| {
            proxy.log_lines().into_iter().filter(|line| !line.starts_with("AUTH")).collect::<Vec<_>>().len()
        };
        let engine = |proxy_address: &str| {
            let mut variables = harness::engine_variables();
            variables.extend([("http_proxy".into(), proxy_address.into())]);
            harness::git(variables)
        };

        let (theirs, their_proxy, proxy_address, address) = place("git", PASSWORD);
        let (worked, said) = theirs.run_git(&[&helper(), &format!("http.proxy={proxy_address}")], &address);
        assert!(worked && theirs.arrived(), "{what}: Git: {said}");
        let (ours, our_proxy, proxy_address, address) = place("engine", PASSWORD);
        let git = engine(&proxy_address);
        git.set_session_credential(&address, USER, PASSWORD);
        ours.arrives(&git, &address, &what);
        println!("{what}:\n  Git    {:?}\n  engine {:?}", their_proxy.log_lines(), our_proxy.log_lines());
        assert_eq!((ours.story(), replies(&our_proxy)), (theirs.story(), replies(&their_proxy)), "{what}");

        // a wrong one: the proxy is named, and nobody is asked for the server's
        let (place, _proxy, proxy_address, address) = place("wrong", WRONG);
        let error = place.run(&engine(&proxy_address), &address).unwrap_err();
        assert!(needs_sign_in(&error).is_none() && format!("{error:#}").contains("proxy"), "{what}: {error:#}");
        assert_eq!(place.story(), ["GET 200 anon"], "{what}");
    });
}

/// The question has a body that never ends. That is waited for as long as for any answer, and then the sign-in goes on another
/// connection.
#[test]
fn a_question_that_never_ends_holds_nobody() {
    gated!();
    side_by_side(&ROWS, |&row| {
        let place = Place::new("endless", row, &["--open-list", "--endless-question"]);
        let git = place.signed_in();
        git.set_network_timeouts(Duration::from_secs(3), Duration::from_secs(3));
        let begin = Instant::now();
        place.arrives(&git, &place.address(), &format!("{row:?}"));
        println!("{row:?}: {:?} {:?}", begin.elapsed(), place.served());
        assert!(begin.elapsed() < Duration::from_secs(20), "{row:?}: {:?}", begin.elapsed());
        assert_eq!(place.served(), ["GET", "POST", "POST"], "{row:?}");
    });
}

/// The kept connection ends when the question comes on it with the sign-in: once more, and no more than that.
#[test]
fn the_question_with_the_sign_in_goes_once_more_on_a_closed_connection() {
    gated!();
    side_by_side(&ROWS, |&row| {
        for always in [false, true] {
            let what = format!("{row:?}, always {always}");
            let mut options = vec!["--open-list", "--hang-up-on", "POST", "--hang-up-signed"];
            options.extend(always.then_some("--hang-up-always"));
            let theirs = Place::new(&format!("closed-{always}-git"), row, &options);
            let (worked, said) = theirs.run_git(&[&helper()], &theirs.address());
            assert_eq!(worked, !always, "{what}: Git: {said}");
            let ours = Place::new(&format!("closed-{always}-engine"), row, &options);
            let ended = ours.run(&ours.signed_in(), &ours.address());
            println!("{what}: {:?} {ended:?}", ours.served());
            assert_eq!((ended.is_ok(), ours.arrived()), (!always, !always), "{what}: {ended:?}");
            assert!(
                ended.is_ok() || needs_sign_in(&ended.unwrap_err()).is_none(),
                "{what}: the sign-in was not refused"
            );
            assert_eq!(ours.served(), theirs.served(), "{what}");
            assert_eq!(ours.served(), ["GET", "POST", "POST", "POST"], "{what}");
        }
    });
}

/// The same, and the server says nothing to the last one: Cancel ends it, and nothing more is sent.
#[test]
fn a_cancel_ends_the_question_that_went_once_more() {
    gated!();
    side_by_side(&ROWS, |&row| {
        let options = ["--open-list", "--hang-up-on", "POST", "--hang-up-signed", "--hang-up-then-silent"];
        let place = Place::new("cancel", row, &options);
        let git = place.signed_in();
        let work = place.remote(&place.address());
        let (cancel, all) = (Cancel::new(), ["GET", "POST", "POST", "POST"]);
        let (ended, took) = std::thread::scope(|scope| {
            let running = scope.spawn(|| {
                let ended = if row.operation == "clone" {
                    git.clone_repository(&place.address(), &place.scratch.path("copy"), &cancel, None).map(drop)
                } else {
                    git.open(&work).and_then(|location| git.fetch(&location, &cancel, None))
                };
                (ended, Instant::now())
            });
            let begin = Instant::now();
            while place.served() != all && begin.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(200));
            let cancelled = Instant::now();
            cancel.cancel();
            let (ended, at) = running.join().unwrap();
            (ended, at.saturating_duration_since(cancelled))
        });
        assert!(ended.as_ref().is_err_and(is_cancelled), "{row:?}: {ended:?}");
        assert!(took < Duration::from_secs(2), "{row:?}: {took:?}");
        assert_eq!(place.served(), all, "{row:?}");
        assert!(!place.arrived() && !place.scratch.path("copy").exists(), "{row:?}");
    });
}

/// A submodule is fetched by the same requests.
#[test]
fn a_submodule_gets_the_sign_in_with_its_objects() {
    gated!();
    let place = Place::new("submodule", Row { operation: "fetch", secure: false }, &["--open-list"]);
    let work = superproject(&place.scratch, &place.server, None);
    let git = place.signed_in();
    let location = git.open(&work).unwrap();
    git.initialize_submodules(&location, &["libs/lib".to_string()], None, &Cancel::new()).unwrap();
    assert_eq!(run_git(&work.join("libs/lib"), &["rev-parse", "HEAD"]), place.commit);
    assert_eq!(place.story(), ["GET 200 anon", "POST 401 anon", "POST 200 auth"]);
}
