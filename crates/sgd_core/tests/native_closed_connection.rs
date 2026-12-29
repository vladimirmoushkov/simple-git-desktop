//! A server, or something on the way to it, may end a connection it had kept open at any moment. That shows only when the next
//! request comes on it. As libcurl does for Git, the engine sends a question again then, once, on a new connection. A question
//! is the list of references, also the one before a push, and what asks for objects. Git is the twin of these rows: each has to
//! end as Git's does, after the same requests. What is pushed is never sent again like that (`native_push_connection.rs` has
//! what happens to it).
//!
//! The server is `native_transport/http_backend_server.py` (this computer only). Gated by
//! `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1` like the other network tests.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{PASSWORD, Scratch, USER, init, run_git, serial, try_git};
use sgd_core::{Cancel, Progress, PushEnd, push_unsure};
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
    };
}

#[derive(Clone, Copy, Debug)]
struct Row {
    name: &'static str,
    /// What the server does with its connections.
    options: &'static [&'static str],
    secure: bool,
    operation: &'static str,
    /// How many more branches the server has. The question for objects names each.
    branches: usize,
}

/// Each of `servers` over http and https, for each of `operations`.
fn rows(servers: &[(&'static str, &'static [&'static str])], operations: &[&'static str]) -> Vec<Row> {
    let mut rows = Vec::new();
    for &(name, options) in servers {
        for secure in [false, true] {
            rows.extend(operations.iter().map(|operation| Row { name, options, secure, operation, branches: 0 }));
        }
    }
    rows
}

const READS: &[&str] = &["fetch", "clone"];

/// The row whose push waits for `PAUSE` between the list and the pack.
const IDLE: &str = "ended before the push";
const PAUSE: Duration = Duration::from_millis(1_200);

/// Each request as the number of its connection and the method.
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

/// Before what the engine says of a push that the server may have taken.
const MAY_HAVE_ARRIVED: &str = "unsure";

/// How one of the two ended, and what its server was asked.
#[derive(Debug)]
struct Ran {
    /// What was said when it failed. After a success the commit is where it belongs.
    ended: Result<(), String>,
    served: Vec<String>,
}

impl Ran {
    /// The methods of the requests, whatever connection they came on.
    fn asked(&self) -> Vec<&str> {
        self.served.iter().map(|request| request.split_once(' ').unwrap().1).collect()
    }
}

/// `count` branches with a commit each.
fn add_branches(bare: &Path, count: usize) {
    let mut commits = String::new();
    for number in 0..count {
        commits.push_str(&format!(
            "commit refs/heads/more/{number}\ncommitter A <a@example.test> 1700000000 +0000\ndata <<END\n{number}\nEND\n\n"
        ));
    }
    let mut import = harness::oracle_command(bare);
    let mut import = import.args(["fast-import", "--quiet"]).stdin(Stdio::piped()).spawn().unwrap();
    import.stdin.take().unwrap().write_all(commits.as_bytes()).unwrap();
    assert!(import.wait().unwrap().success());
}

fn run(row: &Row, by_git: bool) -> Ran {
    let who = if by_git { "git" } else { "engine" };
    let name = format!("closed-{}-{}-{}-{who}", row.name, row.secure, row.operation);
    let scratch = Scratch::new(&name.replace('-', "_"));
    let tls = init().root.join("tls");
    let (cert, key) = (tls.join("cert.pem"), tls.join("key.pem"));
    // (it asks for a sign-in, so that there is a second GET on the first connection)
    let mut options = vec!["--user", USER, "--password", PASSWORD];
    options.extend(row.options);
    if row.secure {
        options.extend(["--tls-cert", cert.to_str().unwrap(), "--tls-key", key.to_str().unwrap()]);
    }
    let server = harness::backend(&name, &options);
    let bare = server.bare("r");
    let seed = scratch.work("seed");
    harness::commit(&seed, "served.txt", "served", "served");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    add_branches(&bare, row.branches);
    let scheme = if row.secure { "https" } else { "http" };
    // (each asks without the sign-in first, wherever it has it from)
    let sign_in = if by_git { format!("{USER}:{PASSWORD}@") } else { String::new() };
    let address = format!("{scheme}://{sign_in}127.0.0.1:{}/r.git", server.port);
    let (work, copy) = (scratch.work("work"), scratch.path("copy"));
    run_git(&work, &["remote", "add", "origin", &address]);
    if row.operation == "push" {
        run_git(&work, &["fetch", "--quiet", bare.to_str().unwrap(), "main"]);
        run_git(&work, &["reset", "--quiet", "--hard", "FETCH_HEAD"]);
        harness::commit(&work, "pushed.txt", "pushed", "pushed");
    }
    let ended = if by_git {
        // (libgit2 speaks this version of the protocol only; the certificate is the test's own)
        let mut args = vec!["-c", "protocol.version=0", "-c", "http.sslVerify=false"];
        match row.operation {
            "fetch" => args.extend(["fetch", "origin"]),
            "push" => {
                if row.name == IDLE {
                    let hook = format!("#!/bin/sh\ncat > /dev/null\nsleep {}\n", PAUSE.as_secs_f32());
                    harness::write_hook(&work.join(".git"), "pre-push", &hook);
                }
                args.extend(["push", "origin", "main"]);
            }
            _ => args.extend(["clone", &address, copy.to_str().unwrap()]),
        }
        let (worked, said) = try_git(&work, &args);
        if worked { Ok(()) } else { Err(said) }
    } else {
        let git = harness::git(harness::engine_variables());
        git.trust_certificate("127.0.0.1", server.port, &harness::der_of(&cert));
        git.set_session_credential(&address, USER, PASSWORD);
        let cancel = Cancel::new();
        let ended = match row.operation {
            "fetch" => git.open(&work).and_then(|location| git.fetch(&location, &cancel, None)).map(drop),
            "push" => {
                // (that is told when the list is there, before the pack is made; a hook would need a `sh`)
                let is_waiting = AtomicBool::new(row.name == IDLE);
                let progress = |progress: Progress| {
                    if progress.phase == "Writing objects" && is_waiting.swap(false, Ordering::Relaxed) {
                        std::thread::sleep(PAUSE);
                    }
                };
                let ended = git.open(&work).and_then(|location| {
                    git.push_with_progress(&location, "main", Some("origin"), Some(&progress), &cancel, None)
                });
                assert!(!is_waiting.into_inner(), "nothing told of the list: {ended:?}");
                ended
            }
            _ => git.clone_repository(&address, &copy, &cancel, None).map(drop),
        };
        ended.map_err(|error| {
            let unsure = push_unsure(&error).is_some_and(|unsure| matches!(unsure.end, PushEnd::Interrupted(_)));
            assert!(!unsure || row.operation == "push");
            if unsure { format!("{MAY_HAVE_ARRIVED}: {error:#}") } else { format!("{error:#}") }
        })
    };
    let at = |folder: &Path, reference: &str| try_git(folder, &["rev-parse", "--verify", "--quiet", reference]);
    let arrived = match row.operation {
        "fetch" => at(&work, "refs/remotes/origin/main") == at(&seed, "main"),
        "clone" => copy.exists() && at(&copy, "refs/remotes/origin/main") == at(&seed, "main"),
        _ => at(&bare, "main") == at(&work, "main"),
    };
    assert_eq!(arrived, ended.is_ok(), "{name}: {ended:?}");
    Ran { ended, served: served(&server.log) }
}

/// (The trial: one row after the other, so that what WinHTTP reports belongs to it, three times.)
fn in_turn(rows: &[Row], run: impl Fn(&Row, &str)) {
    for round in 0..3 {
        for row in rows {
            let what = format!("{}, https {}, {}, round {round}", row.name, row.secure, row.operation);
            run(row, &what);
        }
    }
}

fn told(row: &Row, what: &str, by_git: bool) -> Ran {
    use std::io::Write as _;
    let tell = |line: String| {
        let _ = std::io::stderr().write_all(format!("EVIDENCE|row|{}\n", line.replace('\n', " / ")).as_bytes());
    };
    if !by_git {
        tell(format!("{what}|the engine begins"));
    }
    let ran = run(row, by_git);
    tell(format!("{what}|{}|{:?}|{:?}", if by_git { "Git" } else { "engine" }, ran.ended, ran.served));
    ran
}

/// Runs the rows with Git and with the engine, and has those that didn't end alike. `right` says of Git's end whether it is
/// the one the row is there for.
fn as_git(rows: &[Row], right: impl Fn(&Ran) -> bool + Sync) -> Vec<String> {
    let wrong = Mutex::new(Vec::new());
    in_turn(rows, |row, what| {
        let (git, engine) = (told(row, what, true), told(row, what, false));
        let line = format!("{what}:\n  Git    {git:?}\n  engine {engine:?}");
        println!("{line}");
        if !right(&git) || git.ended.is_ok() != engine.ended.is_ok() || git.asked() != engine.asked() {
            wrong.lock().unwrap().push(line);
        }
    });
    wrong.into_inner().unwrap()
}

/// Runs the rows with the engine only, and has those that didn't end as they should.
fn alone(rows: &[Row], right: impl Fn(&Ran) -> bool + Sync) -> Vec<String> {
    let wrong = Mutex::new(Vec::new());
    in_turn(rows, |row, what| {
        let engine = told(row, what, false);
        let line = format!("{what}:\n  engine {engine:?}");
        println!("{line}");
        if !right(&engine) {
            wrong.lock().unwrap().push(line);
        }
    });
    wrong.into_inner().unwrap()
}

/// The end of a test: all that went wrong, and not only the first of it.
fn none(wrong: &[Vec<String>]) {
    let wrong = wrong.concat();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Every connection ends after its answer, at once or a moment later, and no answer says so.
#[test]
fn a_server_that_ends_each_connection_after_its_answer_is_asked_on_new_ones() {
    gated!();
    let servers = [
        ("at once", &["--close-silently"][..]),
        ("after 2 ms", &["--close-silently", "--close-late", "2"]),
        ("after 20 ms", &["--close-silently", "--close-late", "20"]),
    ];
    none(&[as_git(&rows(&servers, READS), |git| git.ended.is_ok())]);
}

/// The request had come on the connection when that ended: the GET with the sign-in, or the POST (also with its body unread,
/// which resets the connection).
#[test]
fn a_question_that_meets_the_end_of_its_connection_goes_once_more() {
    gated!();
    let servers = [
        ("on the GET", &["--hang-up-on", "GET"][..]),
        ("on the POST", &["--hang-up-on", "POST"]),
        ("on the POST, unread", &["--hang-up-on", "POST", "--hang-up-unread"]),
    ];
    none(&[
        as_git(&rows(&servers, READS), |git| git.ended.is_ok()),
        as_git(&rows(&servers[..1], &["push"]), |git| git.ended.is_ok()),
    ]);
}

/// The connection ends while the question is still being sent. (Whether Git asks again then depends on the moment: not when
/// its sending fails.)
#[test]
fn a_question_that_cannot_be_sent_to_its_end_goes_once_more() {
    gated!();
    let servers = [("on a large POST", &["--hang-up-on", "POST", "--hang-up-unread", "--small-window"][..])];
    let large: Vec<_> = rows(&servers, &["clone"]).into_iter().map(|row| Row { branches: 4_000, ..row }).collect();
    none(&[alone(&large, |engine| engine.ended.is_ok() && engine.asked() == ["GET", "GET", "POST", "POST"])]);
}

/// It goes once more and no more often: on a new connection nobody can say that the old one was at fault.
#[test]
fn a_server_that_never_answers_a_question_gets_it_twice() {
    gated!();
    let servers = [
        ("never the POST", &["--hang-up-on", "POST", "--hang-up-always"][..]),
        ("never the POST, unread", &["--hang-up-on", "POST", "--hang-up-always", "--hang-up-unread"]),
    ];
    let twice = |git: &Ran| git.ended.is_err() && git.asked() == ["GET", "GET", "POST", "POST"];
    none(&[as_git(&rows(&servers, READS), twice)]);
}

/// A first request has a connection of its own, and that this one ends is the server's answer.
#[test]
fn a_new_connection_that_ends_is_not_made_again() {
    gated!();
    let servers = [
        ("nothing, new", &["--hang-up-on", "GET", "--hang-up-always"][..]),
        ("nonsense, new", &["--hang-up-on", "GET", "--hang-up-always", "--hang-up-saying", "nonsense"]),
        ("half, new", &["--hang-up-on", "GET", "--hang-up-always", "--hang-up-saying", "half"]),
    ];
    let once = |ran: &Ran| ran.ended.is_err() && ran.asked() == ["GET"];
    none(&[as_git(&rows(&servers[..2], READS), once), alone(&rows(&servers[2..], READS), once)]);
}

/// Something came back on the kept connection, so the server had the question. That it is broken is an error at once. (Over
/// http Git takes the beginning of an answer for a list that is empty, asks for it in an older way, and ends well with nothing.)
/// WinHTTP doesn't report a line that is no answer: for the engine nothing came, and there the question goes once more.
#[test]
fn a_broken_answer_is_not_asked_for_again() {
    gated!();
    let to_the_get = [
        ("nonsense to the GET", &["--hang-up-on", "GET", "--hang-up-saying", "nonsense"][..]),
        ("half to the GET", &["--hang-up-on", "GET", "--hang-up-saying", "half"]),
    ];
    let to_the_post = [
        ("nonsense to the POST", &["--hang-up-on", "POST", "--hang-up-saying", "nonsense"][..]),
        ("half to the POST", &["--hang-up-on", "POST", "--hang-up-saying", "half"]),
    ];
    let get = |ran: &Ran| ran.ended.is_err() && ran.asked() == ["GET", "GET"];
    let post = |ran: &Ran| ran.ended.is_err() && ran.asked() == ["GET", "GET", "POST"];
    let nonsense = rows(&to_the_get[..1], READS);
    none(&[
        if cfg!(windows) {
            alone(&nonsense, |engine| engine.ended.is_ok() && engine.asked() == ["GET", "GET", "GET", "POST"])
        } else {
            as_git(&nonsense, get)
        },
        alone(&rows(&to_the_get[1..], READS), get),
        as_git(&rows(&to_the_post[..1], READS), post),
        alone(&rows(&to_the_post[1..], READS), post),
    ]);
}

/// A push after a second of other work: the end of the connection has come long before, and the push goes out on a new one.
#[test]
fn a_push_after_the_end_of_its_connection_goes_out_once() {
    gated!();
    let servers = [(IDLE, &["--idle-ms", "100"][..])];
    none(&[as_git(&rows(&servers, &["push"]), |git| git.ended.is_ok() && git.asked() == ["GET", "GET", "POST"])]);
}

/// Git sends a push again, too. Where the engine knows that the connection was an old one it reads the server's list first,
/// which says whether the push has arrived; with WinHTTP it says that it may have.
#[test]
fn what_is_pushed_does_not_go_again_unasked() {
    gated!();
    none(&[alone(&rows(&[("on the push", &["--hang-up-on", "POST"])], &["push"]), |engine| {
        if cfg!(windows) {
            let unsure = engine.ended.as_ref().is_err_and(|said| said.starts_with(MAY_HAVE_ARRIVED));
            return unsure && engine.asked() == ["GET", "GET", "POST"];
        }
        engine.ended.is_ok() && !engine.asked().windows(2).any(|two| two == ["POST", "POST"])
    })]);
}
