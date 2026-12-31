//! A server with two addresses, of which the first one does not answer: Git (curl) tries the second one after 200 ms, beside the
//! first, and so does the app, over http, ssh and git://. One time limit counts for all addresses, Cancel ends all tries, and
//! no socket is left behind.
//!
//! The name is `localhost`, which has `::1` and `127.0.0.1` on Windows and macOS. On Linux it may have one address only, so there
//! each test runs this program again behind `native_transport/two_addresses.c`. Needs `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, commit, engine_variables, heard, init, run_git, serial, try_git};
use sgd_core::{Cancel, Git, GitAuthentication, GitAuthenticationKind, is_cancelled, timed_out};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Set where a name has its two addresses from the rig.
const RIG: &str = "SGD_TWO_ADDRESSES";

/// Runs `body` where `localhost` has two addresses: here, or on Linux in this program, started again for the test `name`.
fn with_two_addresses(name: &str, body: impl FnOnce()) {
    if !harness::enabled() {
        return;
    }
    if !cfg!(target_os = "linux") || std::env::var_os(RIG).is_some() {
        let _serial = serial();
        init();
        return body();
    }
    let folder = std::env::temp_dir().join(format!("sgd-two-addresses-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let library = folder.join("two_addresses.so");
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/native_transport/two_addresses.c");
    let built = Command::new("cc").args(["-shared", "-fPIC", "-o"]).arg(&library).args([source, "-ldl"]).status();
    assert!(built.expect("a C compiler `cc`").success());
    let mut again = Command::new(std::env::current_exe().unwrap());
    again.args(["--exact", name, "--nocapture"]).env("LD_PRELOAD", &library).env(RIG, "1");
    let output = again.output().unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    let said = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
    println!("{said}");
    assert!(output.status.success() && said.contains("test result: ok. 1 passed"), "{said}");
}

/// What is at an address where the server is not.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Dead {
    /// Nobody listens. Windows says so only after 2 seconds, in which it tries again.
    Refuses,
    /// Nothing comes back at all.
    #[cfg_attr(windows, allow(dead_code))]
    Silent,
}

/// `Silent` can't be had on Windows without an address outside of this computer; what refuses is silent for 2 seconds there.
const SILENT: Dead = if cfg!(windows) { Dead::Refuses } else { Dead::Silent };

/// How long a connection may take: less than what Windows needs to refuse one.
const LIMIT: Duration = Duration::from_millis(if cfg!(windows) { 1500 } else { 4000 });

/// A listener that takes nobody, with a queue that is full: the system drops what comes then.
struct Silence {
    _listener: TcpListener,
    _queue: Vec<TcpStream>,
}

fn silence(at: SocketAddr) -> std::io::Result<Silence> {
    let listener = TcpListener::bind(at)?;
    #[cfg(unix)]
    {
        // SAFETY: the listener is open; this only makes its queue short.
        assert_eq!(unsafe { libc::listen(std::os::fd::AsRawFd::as_raw_fd(&listener), 1) }, 0);
    }
    let mut queue = Vec::new();
    while let Ok(connection) = TcpStream::connect_timeout(&at, Duration::from_millis(500)) {
        queue.push(connection);
        assert!(queue.len() < 1000, "the queue of {at} is never full");
    }
    Ok(Silence { _listener: listener, _queue: queue })
}

/// Who serves at the second address.
#[derive(Clone)]
enum Behind {
    /// The harness's server at this port of 127.0.0.1.
    Port(u16),
    /// `git daemon`, one for each connection, with the repositories of this folder.
    Daemon(PathBuf),
}

impl Behind {
    fn serve(self, near: TcpStream) {
        let other = near.try_clone().unwrap();
        match self {
            Behind::Port(port) => {
                let far = TcpStream::connect(("127.0.0.1", port)).unwrap();
                pass(near, far.try_clone().unwrap(), other, far);
            }
            Behind::Daemon(root) => {
                let mut daemon = Command::new(&init().server_git);
                let base = format!("--base-path={}", root.display());
                daemon.args(["daemon", "--inetd", "--export-all", &base]);
                let mut daemon = daemon.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
                let (stdin, stdout) = (daemon.stdin.take().unwrap(), daemon.stdout.take().unwrap());
                std::thread::spawn(move || copy(&near, stdin));
                copy(stdout, &other);
                let _ = other.shutdown(Shutdown::Both);
                let _ = daemon.wait();
            }
        }
    }
}

/// (`std::io::copy` lets the system copy from a socket to a pipe on Linux, and did not come back with a request that was there.)
fn copy(mut from: impl Read, mut to: impl Write) {
    let mut buffer = [0; 8192];
    while let Ok(count @ 1..) = from.read(&mut buffer) {
        if to.write_all(&buffer[..count]).is_err() {
            return;
        }
    }
}

/// Passes on what comes in both directions, until both have ended.
fn pass(near: TcpStream, far: TcpStream, near_too: TcpStream, far_too: TcpStream) {
    std::thread::spawn(move || {
        copy(&near, &far);
        let _ = far.shutdown(Shutdown::Write);
    });
    copy(&far_too, &near_too);
    let _ = near_too.shutdown(Shutdown::Both);
}

/// A port of `name`: its first address is dead, at the second one is `behind`, or it is dead, too.
struct Place {
    port: u16,
    _silent: Vec<Silence>,
}

fn place(name: &str, dead: Dead, behind: Option<Behind>) -> Place {
    let mut addresses: Vec<_> = (name, 0).to_socket_addrs().unwrap().map(|address| address.ip()).collect();
    addresses.dedup();
    assert_eq!(addresses.len(), 2, "{name} has not two addresses: {addresses:?}");
    // (the port has to be free at both)
    for _ in 0..50 {
        let listener = TcpListener::bind((addresses[1], 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let first = SocketAddr::new(addresses[0], port);
        let Ok(probe) = TcpListener::bind(first) else { continue };
        drop(probe);
        let mut silent = Vec::new();
        if dead == Dead::Silent {
            silent.push(silence(first).unwrap());
        }
        if let Some(behind) = behind {
            std::thread::spawn(move || {
                for connection in listener.incoming() {
                    let (behind, connection) = (behind.clone(), connection.unwrap());
                    std::thread::spawn(move || behind.serve(connection));
                }
            });
        } else {
            drop(listener);
            if dead == Dead::Silent {
                silent.push(silence(SocketAddr::new(addresses[1], port)).unwrap());
            }
        }
        return Place { port, _silent: silent };
    }
    panic!("no port is free at both addresses of {name}");
}

/// The sockets of this process, or on Windows those of its connections to `port` that are not made yet.
#[cfg_attr(unix, allow(unused_variables))]
fn sockets(port: u16) -> usize {
    #[cfg(unix)]
    {
        let numbers =
            std::fs::read_dir("/dev/fd").unwrap().filter_map(|entry| entry.unwrap().file_name().to_str()?.parse().ok());
        let is_socket = |number: &i32| {
            // SAFETY: `fstat` writes the whole struct when it says 0, and an unknown number is an error only.
            unsafe {
                let mut about: libc::stat = std::mem::zeroed();
                libc::fstat(*number, &mut about) == 0 && about.st_mode & libc::S_IFMT == libc::S_IFSOCK
            }
        };
        numbers.filter(is_socket).count()
    }
    #[cfg(windows)]
    {
        let table = Command::new("netstat").args(["-a", "-n", "-o"]).output().expect("netstat");
        let table = String::from_utf8_lossy(&table.stdout).into_owned();
        let (to, of) = (format!(":{port}"), std::process::id().to_string());
        let is_ours = |line: &&str| {
            // protocol, own address, the other's address, state, process
            let words: Vec<_> = line.split_whitespace().collect();
            matches!(words[..], [_, _, other, "SYN_SENT", process] if other.ends_with(&to) && process == of)
        };
        table.lines().filter(is_ours).count()
    }
}

/// Fails when more sockets stay than there were. (Where the server's side of a connection is in this process, it ends a moment
/// later. On Windows a try that is left to itself is over after 2 seconds, so there the first look counts.)
fn none_is_left(what: &str, before: usize, port: u16) {
    let begun = Instant::now();
    let mut now = sockets(port);
    while now > before && cfg!(unix) && begun.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
        now = sockets(port);
    }
    assert!(now <= before, "{what}: {now} sockets, before it {before}");
}

fn engine(connect: Duration) -> Git {
    let git = harness::git(engine_variables());
    git.set_network_timeouts(connect, Duration::from_secs(30));
    git
}

/// Repositories, and how each kind of address gets to them.
struct Table {
    scratch: Scratch,
    http: harness::Server,
    ssh: harness::Server,
    commit: String,
}

const SCHEMES: [&str; 3] = ["http", "ssh", "git"];

impl Table {
    fn new(name: &str) -> Table {
        let scratch = Scratch::new(name);
        let work = scratch.work("served");
        let commit = commit(&work, "a.txt", "a", "a commit");
        let (http, ssh) = (harness::backend(name, &[]), harness::ssh_backend(&format!("{name}-ssh"), &[]));
        for root in [&http.root, &ssh.root] {
            let bare = root.join("a.git");
            run_git(&work, &["clone", "--quiet", "--bare", ".", bare.to_str().unwrap()]);
        }
        Table { scratch, http, ssh, commit }
    }

    fn behind(&self, scheme: &str) -> Behind {
        match scheme {
            "http" => Behind::Port(self.http.port),
            "ssh" => Behind::Port(self.ssh.port),
            _ => Behind::Daemon(self.http.root.clone()),
        }
    }

    /// The engine's fetch over `scheme` from `name`, into a new repository: how it ended, and how long it took.
    fn fetch(&self, git: &Git, scheme: &str, name: &str, port: u16, cancel: &Cancel) -> (anyhow::Result<()>, Duration) {
        static NUMBER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let number = NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let work = self.scratch.work(&format!("ours-{number}"));
        let user = if scheme == "ssh" { "git@" } else { "" };
        run_git(&work, &["remote", "add", "origin", &format!("{scheme}://{user}{name}:{port}/a.git")]);
        let profiles = (scheme == "ssh").then(|| {
            let folder = init().root.join("home/.ssh");
            std::fs::create_dir_all(&folder).unwrap();
            let key = init().servers.host_public_key(false);
            let file = std::fs::OpenOptions::new().create(true).append(true).open(folder.join("known_hosts"));
            file.unwrap().write_all(format!("[{name}]:{port} {key}\n").as_bytes()).unwrap();
            let key_path = Some(init().servers.keys.ed25519.to_string_lossy().into_owned());
            let profile = GitAuthentication { kind: GitAuthenticationKind::OpenSshKey, client_path: None, key_path };
            HashMap::from([("origin".to_string(), profile)])
        });
        let at = git.open(&work).unwrap();
        let begun = Instant::now();
        let ended = git.fetch(&at, cancel, profiles.as_ref()).map(drop);
        let took = begun.elapsed();
        if ended.is_ok() {
            assert_eq!(run_git(&work, &["rev-parse", "refs/remotes/origin/main"]).trim(), self.commit);
        }
        (ended, took)
    }
}

#[test]
fn a_server_whose_first_address_is_dead_is_reached_at_the_second() {
    with_two_addresses("a_server_whose_first_address_is_dead_is_reached_at_the_second", || {
        let table = Table::new("next_address");
        let mut rows: Vec<(&str, Dead, &str)> = Vec::new();
        for scheme in SCHEMES {
            rows.push((scheme, Dead::Refuses, "localhost"));
            if SILENT == Dead::Silent {
                rows.push((scheme, Dead::Silent, "localhost"));
            }
        }
        if cfg!(target_os = "linux") {
            rows.push(("http", Dead::Silent, "two-of-one-kind.test"));
        }
        let mut wrong = Vec::new();
        for (scheme, dead, name) in rows {
            let what = format!("{scheme}, {name}, the first address {dead:?}");
            // (With a limit below the 2 seconds of a refusal, WinHTTP without its option was slow the first time only, and the best
            // of three did not show it. With a longer one it waits those 2 seconds every time.)
            let git = engine(if cfg!(windows) && scheme == "http" { LIMIT * 10 } else { LIMIT });
            let place = place(name, dead, Some(table.behind(scheme)));
            // Git is the twin where curl connects for it, which is http here.
            if scheme == "http" && name == "localhost" {
                let twin = table.scratch.work(&format!("git-{}", place.port));
                let address = format!("http://localhost:{}/a.git", place.port);
                let begun = Instant::now();
                let (ok, said) = try_git(&twin, &["fetch", "--quiet", &address, "main:refs/remotes/origin/main"]);
                println!("EVIDENCE|next address|{what}: Git {} ms", begun.elapsed().as_millis());
                assert!(ok, "{what}: Git: {said}");
                assert_eq!(run_git(&twin, &["rev-parse", "refs/remotes/origin/main"]).trim(), table.commit);
            }
            // (the best of three: a machine can be busy, and what waits for the first address waits every time)
            let mut best = Duration::MAX;
            for _ in 0..3 {
                let before = sockets(place.port);
                let (ended, took) = table.fetch(&git, scheme, name, place.port, &Cancel::new());
                none_is_left(&what, before, place.port);
                println!("EVIDENCE|next address|{what}: ours {} ms: {ended:?}", took.as_millis());
                match ended {
                    Ok(()) => best = best.min(took),
                    Err(error) => {
                        wrong.push(format!("{what}: {error:#}"));
                        break;
                    }
                }
            }
            if best != Duration::MAX && best > Duration::from_millis(1200) {
                wrong.push(format!("{what}: {best:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    });
}

fn is_timeout(error: &anyhow::Error) -> bool {
    timed_out(error).is_some() || format!("{error:#}").ends_with("Operation timed out")
}

/// The limit is not one for each address, and where every address refuses, it is not waited for.
#[test]
fn when_no_address_answers_one_limit_counts_for_all() {
    with_two_addresses("when_no_address_answers_one_limit_counts_for_all", || {
        let table = Table::new("no_address");
        let limit = Duration::from_secs(1);
        let mut wrong = Vec::new();
        for (dead, limit) in [(SILENT, limit), (Dead::Refuses, limit * 60)] {
            let git = engine(limit);
            for scheme in SCHEMES {
                let what = format!("{scheme}, both addresses {dead:?}, limit {limit:?}");
                let place = place("localhost", dead, None);
                let before = sockets(place.port);
                let (ended, took) = table.fetch(&git, scheme, "localhost", place.port, &Cancel::new());
                none_is_left(&what, before, place.port);
                let error = ended.expect_err(&what);
                println!("EVIDENCE|next address|{what}: {} ms: {error:#}", took.as_millis());
                let right = if limit > Duration::from_secs(1) {
                    // (Windows refuses after 2 seconds, and WinHTTP asks one address after the other)
                    !is_timeout(&error) && took < limit / 2
                } else if cfg!(windows) && scheme == "http" {
                    // WinHTTP has no limit for all addresses together. With one that is shorter than the 2 seconds in which
                    // Windows refuses, it waits for the refusal of each all the same, and says that there is no connection.
                    took < limit * 10
                } else {
                    // (the clock that Windows gives libgit2 goes in steps of up to 16 ms)
                    is_timeout(&error) && took >= limit * 9 / 10 && took < limit * 9 / 5
                };
                if !right {
                    wrong.push(format!("{what}: {took:?}: {error:#}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    });
}

#[test]
fn a_cancel_ends_the_tries_of_all_addresses() {
    with_two_addresses("a_cancel_ends_the_tries_of_all_addresses", || {
        let table = Table::new("cancel_addresses");
        let git = engine(Duration::from_secs(20));
        for scheme in SCHEMES {
            let what = format!("{scheme}, cancelled");
            let place = place("localhost", SILENT, None);
            let (cancel, before) = (Cancel::new(), sockets(place.port));
            heard::take();
            let (error, at, returned) = std::thread::scope(|scope| {
                // (both addresses are being tried by then, and Windows has refused neither)
                let canceller = scope.spawn(|| {
                    std::thread::sleep(Duration::from_millis(700));
                    heard::listen();
                    let at = Instant::now();
                    cancel.cancel();
                    at
                });
                let (ended, _) = table.fetch(&git, scheme, "localhost", place.port, &cancel);
                let returned = Instant::now();
                (ended.expect_err(&what), canceller.join().unwrap(), returned)
            });
            none_is_left(&what, before, place.port);
            println!(
                "EVIDENCE|next address|{what}: {} ms later: {error:#}",
                returned.saturating_duration_since(at).as_millis()
            );
            assert!(is_cancelled(&error), "{what}: {error:#}");
            assert!(returned >= at && returned - at < Duration::from_secs(1), "{what}: {:?}", returned - at);
        }
    });
}
