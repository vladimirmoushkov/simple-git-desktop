//! A server, or something on the way to it, may end a connection it had kept open at any moment. That shows only when the next
//! request comes on it. As libcurl does for Git, the engine sends a question again then, on a new connection. Git is the twin of
//! every row: a fetch and a clone have to end as Git's do, after as many requests.
//!
//! The server is `native_transport/http_backend_server.py` (this computer only). Gated by
//! `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1` like the other network tests. What becomes of a push is in
//! `native_push_connection.rs`.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{PASSWORD, Scratch, USER, init, run_git, serial, try_git};
use sgd_core::Cancel;
use std::path::Path;
use std::sync::Mutex;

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
}

/// Each of `servers` over http and https, for a fetch and a clone.
fn rows(servers: &[(&'static str, &'static [&'static str])]) -> Vec<Row> {
    let mut rows = Vec::new();
    for &(name, options) in servers {
        for secure in [false, true] {
            rows.extend(["fetch", "clone"].map(|operation| Row { name, options, secure, operation }));
        }
    }
    rows
}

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

/// How one of the two ended, and what its server was asked.
#[derive(Debug)]
struct Ran {
    /// What was said when it failed. (A success has the server's commit.)
    ended: Result<(), String>,
    served: Vec<String>,
}

impl Ran {
    /// The methods of the requests, whatever connection they came on.
    fn asked(&self) -> Vec<&str> {
        self.served.iter().map(|request| request.split_once(' ').unwrap().1).collect()
    }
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
    let scheme = if row.secure { "https" } else { "http" };
    // (each asks without the sign-in first, wherever it has it from)
    let sign_in = if by_git { format!("{USER}:{PASSWORD}@") } else { String::new() };
    let address = format!("{scheme}://{sign_in}127.0.0.1:{}/r.git", server.port);
    let (work, copy) = (scratch.work("work"), scratch.path("copy"));
    run_git(&work, &["remote", "add", "origin", &address]);
    let ended = if by_git {
        // (libgit2 speaks this version of the protocol only; the certificate is the test's own)
        let mut args = vec!["-c", "protocol.version=0", "-c", "http.sslVerify=false"];
        match row.operation {
            "fetch" => args.extend(["fetch", "origin"]),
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
            _ => git.clone_repository(&address, &copy, &cancel, None).map(drop),
        };
        ended.map_err(|error| format!("{error:#}"))
    };
    if ended.is_ok() {
        let folder = if row.operation == "fetch" { &work } else { &copy };
        let arrived = run_git(folder, &["rev-parse", "refs/remotes/origin/main"]);
        assert_eq!(arrived, run_git(&seed, &["rev-parse", "main"]), "{name}");
    }
    Ran { ended, served: served(&server.log) }
}

/// Runs the rows with Git and with the engine. `right` says of Git's end whether it is the one the row is there for.
fn as_git(rows: &[Row], right: impl Fn(&Ran) -> bool + Sync) {
    let wrong = Mutex::new(Vec::new());
    // (the trial: one after the other, so that what WinHTTP reports belongs to one row; and each row's end)
    let tell = |line: String| {
        use std::io::Write as _;
        let _ = std::io::stderr().write_all(format!("EVIDENCE|{}\n", line.replace('\n', " / ")).as_bytes());
    };
    (0..3).flat_map(|round| rows.iter().map(move |row| (round, row))).for_each(|(round, row)| {
        let what = format!("{}, https {}, {}, round {round}", row.name, row.secure, row.operation);
        tell(format!("row|{what}|begins"));
        let git = run(row, true);
        tell(format!("row|{what}|Git|{:?}|{:?}", git.ended, git.served));
        tell(format!("row|{what}|the engine begins"));
        let engine = run(row, false);
        tell(format!("row|{what}|engine|{:?}|{:?}", engine.ended, engine.served));
        let line = format!("{what}:\n  Git    {git:?}\n  engine {engine:?}");
        println!("{line}");
        if !right(&git) || git.ended.is_ok() != engine.ended.is_ok() || git.asked() != engine.asked() {
            wrong.lock().unwrap().push(line);
        }
    });
    let wrong = wrong.into_inner().unwrap();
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
    as_git(&rows(&servers), |git| git.ended.is_ok());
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
    as_git(&rows(&servers), |git| git.ended.is_ok());
}

/// It goes once more and no more often: on a new connection nobody can say that the old one was at fault.
#[test]
fn a_server_that_never_answers_a_question_gets_it_twice() {
    gated!();
    let servers = [
        ("never the POST", &["--hang-up-on", "POST", "--hang-up-always"][..]),
        ("never the POST, unread", &["--hang-up-on", "POST", "--hang-up-always", "--hang-up-unread"]),
    ];
    as_git(&rows(&servers), |git| {
        git.ended.is_err() && git.asked().iter().filter(|method| **method == "POST").count() == 2
    });
}
