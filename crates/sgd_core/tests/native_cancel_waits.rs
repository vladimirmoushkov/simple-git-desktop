//! Cancel ends a wait for a server at once, in whatever the operation waits for: the connection, the TLS or SSH handshake, an
//! answer, or room to send. It was noticed only when libgit2 called back, so not before the read timeout (120 s) with a
//! server that says nothing.
//!
//! The servers are threads of this test on 127.0.0.1. Needs `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`; prints `SKIPPED`
//! without it.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, engine_variables, heard, init, run_git, serial};
use sgd_core::{Cancel, Cancelled, Git, Progress, PushEnd, RepositoryLocation, push_unsure};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The promise is 100 ms: a wait asks every 50 ms, and nothing waits after that. The rest is for a busy machine: with several
/// builds beside it, a push that was sending once took 449 ms. The times are printed.
const SOON: Duration = Duration::from_secs(1);

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
    };
}

fn engine() -> Git {
    init();
    let git = harness::git(engine_variables());
    git.set_network_timeouts(Duration::from_secs(20), Duration::from_secs(20));
    git
}

/// What is run with a cancel, and how it ended.
type Operation<'a> = Box<dyn Fn(&Cancel) -> anyhow::Result<()> + 'a>;

/// A server that keeps its connections and gives each to `serve`. The number says how many came.
struct Held {
    port: u16,
    came: Arc<AtomicUsize>,
}

fn held(serve: impl Fn(&mut TcpStream) + Send + Sync + 'static) -> Held {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (port, came) = (listener.local_addr().unwrap().port(), Arc::new(AtomicUsize::new(0)));
    let (counter, serve, kept) = (came.clone(), Arc::new(serve), Arc::new(Mutex::new(Vec::new())));
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let Ok(mut connection) = connection else { return };
            let (counter, serve, kept) = (counter.clone(), serve.clone(), kept.clone());
            std::thread::spawn(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                serve(&mut connection);
                kept.lock().unwrap().push(connection);
            });
        }
    });
    Held { port, came }
}

/// Reads a request's head.
fn head(connection: &mut TcpStream) -> String {
    let (mut text, mut byte) = (Vec::new(), [0]);
    while !text.ends_with(b"\r\n\r\n") && connection.read(&mut byte).is_ok_and(|count| count == 1) {
        text.push(byte[0]);
    }
    String::from_utf8_lossy(&text).into_owned()
}

/// How long after the cancel its wait heard of it, and the operation ended.
struct After {
    heard: Duration,
    ended: Duration,
}

/// Runs `body`, cancels it once `ready` and 300 ms have passed, and says how it ended and how long after the cancel.
fn cancelled<T>(ready: impl Fn() -> bool + Sync, body: impl FnOnce(&Cancel) -> T) -> (T, After) {
    let cancel = Cancel::new();
    heard::take();
    std::thread::scope(|scope| {
        let canceller = scope.spawn(|| {
            let begun = Instant::now();
            while !ready() && begun.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(300));
            heard::listen();
            let at = Instant::now();
            cancel.cancel();
            at
        });
        let ended = body(&cancel);
        let returned = Instant::now();
        let at = canceller.join().unwrap();
        assert!(returned >= at, "it ended before the cancel");
        (ended, After { heard: heard::take().unwrap_or(returned) - at, ended: returned - at })
    })
}

/// A clone removes its folder before it ends, and that takes as long as the system's disk does (up to 1.8 s on GitHub's Windows
/// machines): it has more time after its wait has heard of the cancel.
fn is_soon(what: &str, After { heard, ended }: After) {
    println!("EVIDENCE|cancel: {what}: {} ms, heard after {} ms", ended.as_millis(), heard.as_millis());
    assert!(heard < SOON, "{what}: heard {heard:?} after the cancel");
    let limit = if what.ends_with("clone") { Duration::from_secs(5) } else { SOON };
    assert!(ended < limit, "{what}: {ended:?} after the cancel, heard after {heard:?}");
}

fn was_cancelled(what: &str, ended: anyhow::Result<()>, waited: After) {
    let error = ended.expect_err(what);
    assert!(error.chain().any(|cause| cause.is::<Cancelled>()), "{what}: {error:#}");
    is_soon(what, waited);
}

fn work_with(scratch: &Scratch, git: &Git, address: &str) -> RepositoryLocation {
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", address]);
    run_git(&work, &["config", "branch.main.remote", "origin"]);
    run_git(&work, &["config", "branch.main.merge", "refs/heads/main"]);
    git.open(&work).unwrap()
}

/// http waits for the answer, https for the TLS handshake, ssh for the greeting.
#[test]
fn every_operation_ends_while_a_server_says_nothing() {
    gated!();
    for scheme in ["http", "https", "ssh"] {
        let scratch = Scratch::new("cancel_silent");
        let git = engine();
        let server = held(|_| ());
        let user = if scheme == "ssh" { "git@" } else { "" };
        let address = format!("{scheme}://{user}127.0.0.1:{}/a.git", server.port);
        let location = work_with(&scratch, &git, &address);
        let to = scratch.path("clone");
        let operations: [(&str, Operation<'_>); 5] = [
            ("clone", Box::new(|cancel| git.clone_repository(&address, &to, cancel, None).map(|_| ()))),
            ("fetch", Box::new(|cancel| git.fetch(&location, cancel, None))),
            ("pull", Box::new(|cancel| git.pull_with_progress(&location, None, cancel, None))),
            ("push", Box::new(|cancel| git.push_with_progress(&location, "main", None, None, cancel, None))),
            ("check", Box::new(|cancel| git.check_remote(&location, "origin", cancel, None))),
        ];
        for (name, operation) in operations {
            let before = server.came.load(Ordering::SeqCst);
            let (ended, waited) = cancelled(|| server.came.load(Ordering::SeqCst) > before, operation);
            was_cancelled(&format!("{scheme} {name}"), ended, waited);
            assert_eq!(server.came.load(Ordering::SeqCst), before + 1, "{scheme} {name}: it connected again");
        }
        assert!(!to.exists(), "{scheme}: the cancelled clone left its folder");
    }
}

/// Nobody takes the connection: the first ones fill the queue of a listener that never accepts.
#[cfg(target_os = "linux")]
#[test]
fn a_connection_that_is_never_made_ends() {
    gated!();
    let scratch = Scratch::new("cancel_connect");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let mut queue = Vec::new();
    while let Ok(connection) = TcpStream::connect_timeout(&address, Duration::from_millis(300)) {
        queue.push(connection);
        assert!(queue.len() < 10_000, "the queue does not fill");
    }
    for scheme in ["http", "ssh"] {
        let git = engine();
        let user = if scheme == "ssh" { "git@" } else { "" };
        let location = work_with(&scratch, &git, &format!("{scheme}://{user}127.0.0.1:{}/a.git", address.port()));
        let (ended, waited) = cancelled(|| true, |cancel| git.fetch(&location, cancel, None));
        was_cancelled(&format!("{scheme} connect"), ended, waited);
        harness::remove_all(&scratch.path("work"));
    }
}

/// The server lets a push begin and then takes no more of the pack than the system's buffers hold.
#[test]
fn a_push_ends_while_the_server_takes_nothing_more() {
    gated!();
    let scratch = Scratch::new("cancel_sending");
    let posts = Arc::new(AtomicUsize::new(0));
    let seen = posts.clone();
    let server = held(move |connection| {
        loop {
            let request = head(connection);
            if request.starts_with("POST ") && request.contains("\r\nContent-Length: 4\r\n") {
                // (the small request before a large push, which only asks whether it may)
                connection.read_exact(&mut [0; 4]).unwrap();
                let kind = "application/x-git-receive-pack-result";
                write!(connection, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: 0\r\n\r\n").unwrap();
                continue;
            }
            if !request.starts_with("GET ") {
                // (a connection that was only closed asks for nothing)
                seen.fetch_add(usize::from(request.starts_with("POST ")), Ordering::SeqCst);
                return;
            }
            let digits = harness::id_digits();
            let ids = if digits == 64 { " object-format=sha256" } else { "" };
            let first = format!("{} capabilities^{{}}\0report-status delete-refs ofs-delta{ids}\n", "0".repeat(digits));
            let body = format!("001f# service=git-receive-pack\n0000{:04x}{first}0000", first.len() + 4);
            let kind = "application/x-git-receive-pack-advertisement";
            let length = body.len();
            write!(connection, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\n\r\n{body}")
                .unwrap();
        }
    });
    let git = engine();
    let location = work_with(&scratch, &git, &format!("http://127.0.0.1:{}/a.git", server.port));
    // (bytes that cannot be made smaller, more than any buffer between two sockets)
    let mut state = 1_u64;
    let bytes: Vec<u8> = std::iter::repeat_with(|| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as u8
    })
    .take(40_000_000)
    .collect();
    let work = scratch.path("work");
    std::fs::write(work.join("large.bin"), bytes).unwrap();
    run_git(&work, &["add", "large.bin"]);
    run_git(&work, &["commit", "--quiet", "-m", "large"]);
    let (ended, waited) = cancelled(
        || posts.load(Ordering::SeqCst) > 0,
        |cancel| git.push_with_progress(&location, "main", None, None, cancel, None),
    );
    let error = ended.unwrap_err();
    is_soon("sending a pack", waited);
    assert_eq!(push_unsure(&error).map(|unsure| &unsure.end), Some(&PushEnd::Cancelled), "{error:#}");
    let text = format!("{error:#}");
    assert!(text.starts_with("Push stopped; it may have reached the remote. Fetch to check.\n\n"), "{text}");
    assert!(!text.contains("Nothing was changed"), "{text}");
    assert_eq!(posts.load(Ordering::SeqCst), 1, "the pack was sent again");
}

/// Before the pack's first bytes the server has nothing: a cancel in the search for deltas ends the push at once, and says
/// what every cancelled operation says.
#[test]
fn a_push_ends_while_its_pack_is_made() {
    gated!();
    let scratch = Scratch::new("cancel_packing");
    let git = engine();
    let bare = init().servers.http.bare("cancel-packing");
    let address = format!("http://127.0.0.1:{}/cancel-packing.git", init().servers.http.port);
    let location = work_with(&scratch, &git, &address);
    let work = scratch.path("work");
    // (versions of a large file, each compared with ten others: many seconds of work)
    let mut state = 1_u64;
    let mut lines: Vec<String> = std::iter::repeat_with(|| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        format!("{:016x}\n", state)
    })
    .take(250_000)
    .collect();
    for version in 0..25 {
        lines[version * 1000] = format!("version {version}\n");
        std::fs::write(work.join(format!("large-{version}.txt")), lines.concat()).unwrap();
    }
    run_git(&work, &["-c", "core.looseCompression=0", "add", "."]);
    run_git(&work, &["commit", "--quiet", "-m", "large"]);
    let (writing, sending) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let progress = |report: Progress| {
        if report.phase == "Writing objects" {
            assert!(report.can_cancel, "a push offers Cancel to its end: {report:?}");
            writing.fetch_add(1, Ordering::SeqCst);
            sending.fetch_add(usize::from(report.total.is_some()), Ordering::SeqCst);
        }
    };
    let (cancel, at) = (Cancel::new(), Mutex::new(None));
    let stop = |report: Progress| {
        progress(report);
        let mut at = at.lock().unwrap();
        if at.is_none() && writing.load(Ordering::SeqCst) > 0 {
            let cancel = cancel.clone();
            *at = Some(Instant::now() + Duration::from_millis(300));
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                cancel.cancel();
            });
        }
    };
    let ended = git.push_with_progress(&location, "main", None, Some(&stop), &cancel, None);
    let at = at.lock().unwrap().expect("the push never began to write");
    let waited = Instant::now().saturating_duration_since(at);
    let waited = After { heard: waited, ended: waited };
    assert_eq!(sending.load(Ordering::SeqCst), 0, "the pack was sent already, so this proved nothing");
    was_cancelled("making a pack", ended, waited);
    assert_eq!(run_git(&bare, &["for-each-ref"]), "");
}

/// Two fetches wait at the same time; one is cancelled and the other goes on.
#[test]
fn a_cancel_does_not_stop_another_operation() {
    gated!();
    let scratch = Scratch::new("cancel_other");
    let git = engine();
    let server = held(|_| ());
    let location = work_with(&scratch, &git, &format!("http://127.0.0.1:{}/a.git", server.port));
    let other = Cancel::new();
    std::thread::scope(|scope| {
        let goes_on = scope.spawn(|| git.fetch(&location, &other, None));
        while server.came.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
        let to = scratch.path("clone");
        let address = format!("http://127.0.0.1:{}/a.git", server.port);
        let (ended, waited) = cancelled(
            || server.came.load(Ordering::SeqCst) > 1,
            |cancel| git.clone_repository(&address, &to, cancel, None).map(|_| ()),
        );
        was_cancelled("one of two, a clone", ended, waited);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!goes_on.is_finished(), "the other one ended, too");
        other.cancel();
        assert!(goes_on.join().unwrap().is_err());
    });
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    gated!();
    harness::again_with_sha256_names(&[]);
}
