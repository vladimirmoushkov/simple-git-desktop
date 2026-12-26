//! A server that stops saying anything, at each point of a connection, for fetch, clone, push and "Test connection":
//! the operation ends at its time limit, and Cancel ends it at once. The server is
//! `native_transport/fixture_server.py` (mode `stall`, this computer only). Gated by
//! `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, like `native_transport.rs`.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, commit, init, run_git, serial};
use sgd_core::{Cancel, GitAuthentication, GitAuthenticationKind, PushEnd, is_cancelled, push_unsure, timed_out};
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
enum At {
    Connect,
    Handshake,
    AfterTls,
    Request,
    Middle,
    /// as `Middle`, between two chunks
    Chunk,
    /// in the middle of what a push is answered
    Report,
    SshConnect,
    SshRequest,
    SshMiddle,
}

impl At {
    /// (a push has its chunk in `Report`)
    fn operations(self) -> &'static [&'static str] {
        match self {
            At::Chunk => &["fetch", "clone", "test connection"],
            At::Report => &["push"],
            _ => &["fetch", "clone", "push", "test connection"],
        }
    }

    fn is_ssh(self) -> bool {
        matches!(self, At::SshConnect | At::SshRequest | At::SshMiddle)
    }
}

/// Much longer than the limits below, also on a busy machine: what still waits then has no limit.
const NO_END: Duration = Duration::from_secs(30);

/// Runs `operation` against a server that stops at `at`; with `cancel_it`, cancels once the server has stopped.
/// Returns the failure and the time from the server stopping, or from the cancel, to the operation's end. An operation that does not
/// end by itself is cancelled after `NO_END`, so that the next row has its turn; that is a failure with that time.
fn run(at: At, operation: &str, limit: Duration, cancel_it: bool) -> (anyhow::Error, Duration) {
    let scratch = Scratch::new(&format!("silent_{at:?}_{}", operation.replace(' ', "_")));
    let secure = matches!(at, At::Handshake | At::AfterTls);
    let tls = init().root.join("tls");
    let (cert, key) = (tls.join("cert.pem"), tls.join("key.pem"));
    let word = match at {
        At::Connect | At::Handshake | At::SshConnect => "connect",
        At::AfterTls => "tls",
        At::Request | At::SshRequest => "request",
        At::Middle | At::Chunk | At::Report | At::SshMiddle => "middle",
    };
    let mut args = vec!["--mode", "stall", "--at", word];
    let git_text = init().server_git.to_str().unwrap().to_string();
    args.extend(["--git", &git_text]);
    if operation == "test connection" {
        args.extend(["--middle-of", "advertisement"]);
    }
    if matches!(at, At::Chunk | At::Report) {
        args.push("--chunked");
    }
    if at == At::Report {
        args.extend(["--middle-of", "report"]);
    }
    if at == At::AfterTls {
        args.extend(["--cert", cert.to_str().unwrap(), "--key", key.to_str().unwrap()]);
    }
    let name = format!("stall-{at:?}-{}", operation.replace(' ', "_"));
    let server = if matches!(at, At::SshRequest | At::SshMiddle) {
        let early: &[&str] = if operation == "test connection" { &["--stall-early"] } else { &[] };
        harness::ssh_backend(&name, &[&["--stall-at", word], early].concat())
    } else {
        harness::fixture(&name, &args)
    };

    // What is served has one commit, and `work` has one more, large enough not to fit the connection's buffers.
    let work = scratch.work("work");
    commit(&work, "served.txt", "served", "served");
    let bare = server.bare("a");
    run_git(&work, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let mut state = 1u32;
    let noise: Vec<u8> = (0..8 << 20)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect();
    std::fs::write(work.join("large.bin"), noise).unwrap();
    run_git(&work, &["add", "large.bin"]);
    run_git(&work, &["commit", "--quiet", "-m", "large"]);
    // (a fetch and a clone need a pack that has a middle)
    if at == At::SshMiddle && operation != "push" {
        run_git(&work, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    }
    let scheme = match (at.is_ssh(), secure) {
        (true, _) => "ssh",
        (_, true) => "https",
        _ => "http",
    };
    let user = if at.is_ssh() { "git@" } else { "" };
    let url = format!("{scheme}://{user}127.0.0.1:{}/a.git", server.port);
    let profile = at.is_ssh().then(|| {
        let folder = init().root.join("home/.ssh");
        std::fs::create_dir_all(&folder).unwrap();
        let key = init().servers.host_public_key(false);
        std::fs::write(folder.join("known_hosts"), format!("[127.0.0.1]:{} {key}\n", server.port)).unwrap();
        GitAuthentication {
            kind: GitAuthenticationKind::OpenSshKey,
            client_path: None,
            key_path: Some(init().servers.keys.ed25519.to_string_lossy().into_owned()),
        }
    });
    let profiles = profile.clone().map(|profile| HashMap::from([("origin".to_string(), profile)]));
    let reader = scratch.work("reader");
    run_git(&work, &["remote", "add", "origin", &url]);
    run_git(&reader, &["remote", "add", "origin", &url]);

    let git = harness::git(harness::engine_variables());
    if secure {
        git.trust_certificate("127.0.0.1", server.port, &harness::der_of(&cert));
    }
    git.set_network_timeouts(limit, limit);
    let cancel = Cancel::new();
    let done = std::sync::atomic::AtomicBool::new(false);
    let (result, ended, stopped) = std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                if server.log_lines().iter().any(|line| line.starts_with("STALL")) {
                    let stopped = Instant::now();
                    if !cancel_it {
                        while !done.load(std::sync::atomic::Ordering::Relaxed) {
                            if stopped.elapsed() > NO_END {
                                cancel.cancel();
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        return Some(stopped);
                    }
                    std::thread::sleep(Duration::from_millis(200));
                    let cancelled = Instant::now();
                    cancel.cancel();
                    return Some(cancelled);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            None
        });
        let result = match operation {
            "fetch" => git.open(&reader).and_then(|at| git.fetch(&at, &cancel, profiles.as_ref())),
            "clone" => git.clone_repository(&url, &scratch.path("copy"), &cancel, profile.as_ref()).map(drop),
            "push" => git
                .open(&work)
                .and_then(|at| git.push_with_progress(&at, "main", Some("origin"), None, &cancel, profiles.as_ref())),
            _ => git.open(&reader).and_then(|at| git.check_remote(&at, "origin", &cancel, profile.as_ref())),
        };
        let ended = Instant::now();
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        (result, ended, watcher.join().unwrap())
    });
    let error = result.expect_err("the server never finishes");
    let stopped = stopped.unwrap_or_else(|| {
        panic!("{at:?} {operation}: the server did not get there: {error:#}: {:?}", server.log_lines())
    });
    (error, ended.saturating_duration_since(stopped))
}

/// Ends the program as a failure when one operation takes longer than any time limit in it can explain and doesn't hear a cancel
/// either, and says which and what ended before: a wait without an end must not look like a slow test. (The servers end with this process.)
struct EndsIn2Minutes(std::sync::mpsc::Sender<()>);

impl EndsIn2Minutes {
    fn begin(what: String, ended_before: &[String]) -> EndsIn2Minutes {
        let (alive, ended) = std::sync::mpsc::channel::<()>();
        let said = format!("{}\nFAILED: {what} has not ended after 2 minutes\n", ended_before.join("\n"));
        std::thread::spawn(move || {
            if ended.recv_timeout(Duration::from_secs(120)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                // (not with `eprintln`: the test program collects that, and it would go with the exit)
                let _ = std::io::Write::write_all(&mut std::io::stderr(), said.as_bytes());
                std::process::exit(101);
            }
        });
        EndsIn2Minutes(alive)
    }
}

impl Drop for EndsIn2Minutes {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

fn table(at: &[At], cancel_it: bool) {
    if !harness::enabled() {
        println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
        return;
    }
    let _serial = serial();
    let (mut wrong, mut ended) = (Vec::new(), Vec::new());
    for &at in at {
        for operation in at.operations() {
            let limit = Duration::from_secs(if cancel_it { 8 } else { 3 });
            let whole = Instant::now();
            let guard = EndsIn2Minutes::begin(format!("{at:?} {operation}, with Cancel: {cancel_it}"), &ended);
            let (error, took) = run(at, operation, limit, cancel_it);
            drop(guard);
            // (a push that is cut off while it sends may have reached the server: a type of its own)
            let end = push_unsure(&error).map(|unsure| &unsure.end);
            let right = if cancel_it {
                (is_cancelled(&error) || end == Some(&PushEnd::Cancelled)) && took < Duration::from_secs(1)
            } else {
                // (one limit, not one for each step that waits)
                (timed_out(&error).is_some() || matches!(end, Some(PushEnd::TimedOut(..)))) && took < limit + limit / 2
            };
            ended.push(format!("{at:?} {operation}: {took:?} (with its preparation {:?}) {error:#}", whole.elapsed()));
            println!("{}", ended.last().unwrap());
            if !right {
                wrong.push(format!("{at:?} {operation}: {took:?}: {error:#}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

const ALL: [At; 10] = [
    At::Middle,
    At::Chunk,
    At::Report,
    At::Connect,
    At::Handshake,
    At::AfterTls,
    At::Request,
    At::SshConnect,
    At::SshRequest,
    At::SshMiddle,
];

#[test]
fn a_silent_server_ends_every_operation_at_the_time_limit() {
    table(&ALL, false);
}

#[test]
fn cancel_ends_a_wait_on_a_silent_server_at_once() {
    // (100 ms is the promise, the second in `table` is for a busy machine; it was the read limit, 120 s in the app)
    table(&ALL, true);
}

/// How long a fetch of a pack of 50 MB takes, over http and https, beside Git's: to compare two states of the engine.
#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn a_fetch_of_a_large_pack() {
    if !harness::enabled() {
        println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
        return;
    }
    let _serial = serial();
    let scratch = Scratch::new("large_pack");
    let work = scratch.work("work");
    let mut state = 1u32;
    for file in 0..5 {
        let noise: Vec<u8> = (0..10 << 20)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect();
        std::fs::write(work.join(format!("large-{file}.bin")), noise).unwrap();
    }
    run_git(&work, &["add", "."]);
    run_git(&work, &["commit", "--quiet", "-m", "large"]);
    let tip = run_git(&work, &["rev-parse", "main"]);
    let (cert, key, der) = harness::certificate("large-pack");
    for secure in [false, true] {
        let tls = ["--tls-cert", cert.to_str().unwrap(), "--tls-key", key.to_str().unwrap()];
        let scheme = if secure { "https" } else { "http" };
        let server = harness::backend(&format!("large-{scheme}"), if secure { &tls } else { &[] });
        run_git(&work, &["push", "--quiet", server.bare("a").to_str().unwrap(), "main"]);
        let url = format!("{scheme}://127.0.0.1:{}/a.git", server.port);
        let git = harness::git(harness::engine_variables());
        if secure {
            git.trust_certificate("127.0.0.1", server.port, &std::fs::read(&der).unwrap());
        }
        for round in 0..5 {
            let [ours, theirs] = ["ours", "theirs"].map(|who| {
                let folder = scratch.work(&format!("{who}-{scheme}-{round}"));
                run_git(&folder, &["remote", "add", "origin", &url]);
                let begun = Instant::now();
                if who == "ours" {
                    git.fetch(&git.open(&folder).unwrap(), &Cancel::new(), None).map(drop).unwrap();
                } else {
                    run_git(&folder, &["-c", "http.sslVerify=false", "fetch", "--quiet", "origin"]);
                }
                let took = begun.elapsed();
                assert_eq!(run_git(&folder, &["rev-parse", "refs/remotes/origin/main"]), tip);
                harness::remove_all(&folder);
                took
            });
            println!("EVIDENCE|a fetch of 50 MB|{scheme}, round {round}|engine {ours:?}|Git {theirs:?}");
        }
    }
}
