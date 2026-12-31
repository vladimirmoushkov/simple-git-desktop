//! However an operation over https ends, its connection is closed with it. TLS announces the end of a session with a last message,
//! and that can't be sent when the operation was cancelled or the session has failed; the server must not be left waiting on an
//! open connection then, for as long as the application runs. (On Windows the connections are WinHTTP's.)

use super::*;
use sgd_core::Progress;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The open sockets of this process.
fn sockets() -> usize {
    let is_one = |file: &libc::c_int| {
        // SAFETY: a structure of numbers, which the call fills when there is such a file
        unsafe {
            let mut about: libc::stat = std::mem::zeroed();
            libc::fstat(*file, &mut about) == 0 && about.st_mode & libc::S_IFMT == libc::S_IFSOCK
        }
    };
    (0..4096).filter(is_one).count()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum What {
    Fetch,
    Push,
    /// Cancelled when the server has the first request with a body.
    CancelledFetch,
    CancelledPush,
    /// Cancelled at the first number of its progress, when only the list has gone out.
    PushCancelledAtOnce,
    /// With a certificate that the person doesn't trust.
    Untrusted,
}

/// How it ends has to be what the row is about.
#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    Good,
    Cancelled,
    Untrusted,
    Error,
    /// (on the connection of the list the engine looks whether the push has arrived)
    Any,
}

const ROWS: [(What, &str, End, &[&str]); 13] = [
    (What::Fetch, "nothing is wrong", End::Good, &[]),
    (What::Push, "nothing is wrong", End::Good, &[]),
    (What::CancelledFetch, "no answer comes", End::Cancelled, &["--hang-post"]),
    (What::CancelledPush, "no answer comes", End::Cancelled, &["--hang-post"]),
    (What::PushCancelledAtOnce, "the server waits for more", End::Cancelled, &[]),
    (What::Untrusted, "the certificate is refused", End::Untrusted, &[]),
    (What::Fetch, "no goodbye, and no answer", End::Error, &["--hang-up-on", "GET", "--hang-up-always"]),
    (What::Fetch, "no goodbye, and half an answer", End::Error, &["--end", "cut-length", "--end-of", "list"]),
    (What::Fetch, "no goodbye after each answer", End::Good, &["--close-silently"]),
    (What::Push, "no goodbye, and no answer", End::Any, &["--drop-push"]),
    (What::Fetch, "a reset", End::Error, &["--reset", "request"]),
    (What::Fetch, "a reset after a 403", End::Error, &["--reset", "answer"]),
    (What::Push, "a reset after a 403", End::Error, &["--reset", "answer"]),
];

fn run(place: &Place, what: What) -> anyhow::Result<()> {
    let git = if what == What::Untrusted { harness::git(harness::engine_variables()) } else { place.git.clone() };
    let location = git.open(&place.work).unwrap();
    let (cancel, ended) = (Cancel::new(), AtomicBool::new(false));
    let progress = |report: Progress| {
        if what == What::PushCancelledAtOnce && report.phase == "Writing objects" && report.completed.is_some() {
            cancel.cancel();
        }
    };
    std::thread::scope(|scope| {
        if matches!(what, What::CancelledFetch | What::CancelledPush) {
            scope.spawn(|| {
                while place.posts() == 0 && !ended.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::thread::sleep(Duration::from_millis(100));
                cancel.cancel();
            });
        }
        let result = match what {
            What::Fetch | What::CancelledFetch | What::Untrusted => git.fetch(&location, &cancel, None),
            _ => git.push_with_progress(&location, "main", Some("origin"), Some(&progress), &cancel, None),
        };
        ended.store(true, Ordering::Relaxed);
        result
    })
}

fn is_as_meant(ended: &anyhow::Result<()>, end: End) -> bool {
    match (end, ended) {
        (End::Any, _) | (End::Good, Ok(())) | (End::Error, Err(_)) => true,
        (End::Untrusted, Err(error)) => sgd_core::untrusted_certificate(error).is_some(),
        (End::Cancelled, Err(error)) => {
            sgd_core::is_cancelled(error) || push_unsure(error).is_some_and(|unsure| unsure.end == PushEnd::Cancelled)
        }
        _ => false,
    }
}

#[test]
fn no_connection_is_left_open() {
    gated!();
    let proxy = harness::proxy("closes", &[]);
    let mut wrong = Vec::new();
    for (what, name, end, options) in ROWS {
        for (secure, tunnel) in [(false, false), (true, false), (true, true)] {
            if what == What::Untrusted && !secure {
                continue;
            }
            let place = Place::new("closes", secure, options);
            // (a commit that is only there, so that a fetch asks for objects)
            run_git(&place.bare, &["worktree", "add", "--quiet", "--detach", "../there", "main"]);
            let there = place.server.root.join("there");
            harness::commit(&there, "there.txt", "there", "only there");
            run_git(&there, &["branch", "there"]);
            if what == What::PushCancelledAtOnce {
                run_git(&place.work, &["config", "http.postBuffer", "1"]);
            }
            if tunnel {
                run_git(&place.work, &["config", "http.proxy", &format!("http://127.0.0.1:{}", proxy.port)]);
            }
            let before = sockets();
            let ended = run(&place, what);
            let left = sockets().saturating_sub(before);
            let line = format!("{what:?}, {name}, https {secure}, through a tunnel {tunnel}: {left} left open");
            println!("EVIDENCE|open connections|{line}");
            if left > 0 || !is_as_meant(&ended, end) {
                wrong.push(format!("{line}: {ended:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} of these:\n{}", wrong.len(), wrong.join("\n"));
}

/// The server ends the connection when it has the first message of the handshake, or says nothing until the fetch is cancelled.
#[test]
fn no_connection_is_left_open_without_a_session() {
    gated!();
    let place = Place::new("closes-early", true, &[]);
    let location = place.git.open(&place.work).unwrap();
    for ends in [true, false] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        run_git(&place.work, &["remote", "set-url", "origin", &format!("https://127.0.0.1:{port}/a.git")]);
        let cancel = Cancel::new();
        let before = sockets();
        let (error, theirs) = std::thread::scope(|scope| {
            let server = scope.spawn(|| {
                use std::io::Read as _;
                let (mut connection, _) = listener.accept().unwrap();
                assert!(connection.read(&mut [0; 100]).unwrap() > 0);
                if ends {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(100));
                cancel.cancel();
                Some(connection)
            });
            (place.git.fetch(&location, &cancel, None).unwrap_err(), server.join().unwrap())
        });
        // (this process is the server, too)
        let left = sockets() - before - usize::from(theirs.is_some());
        println!("EVIDENCE|open connections|in the handshake, the server ends it {ends}: {left} left open");
        assert_eq!((left, sgd_core::is_cancelled(&error)), (0, !ends), "ends {ends}: {error:#}");
    }
}
