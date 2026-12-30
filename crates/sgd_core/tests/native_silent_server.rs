//! A server that stops saying anything, at each point of a connection, for fetch, clone, push and "Test connection":
//! the operation ends at its time limit, and Cancel ends it at once. Where the server may be at work before the pack there is
//! no limit, only Cancel. The server is
//! `native_transport/fixture_server.py` (mode `stall`, this computer only). Gated by
//! `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, like `native_transport.rs`.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, commit, copy_all, heard, init, made_once, run_git, serial, side_by_side};
use sgd_core::{
    Cancel, GitAuthentication, GitAuthenticationKind, Progress, PushEnd, is_cancelled, push_unsure, timed_out,
};
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The point at which the server says nothing more.
#[derive(Clone, Copy, Debug, PartialEq)]
enum At {
    Connect,
    Handshake,
    AfterTls,
    Request,
    /// The packets before the pack are whole (of a push: those before its report). The server may be counting (or checking what
    /// was pushed), and that has no limit, as with Git.
    BeforeThePack,
    /// One byte after that: nobody stops there to count.
    OneByteLater,
    /// In a packet of the pack, after its first byte. (Of a push: in the pack that is sent; of the connection test: in the list of
    /// references.)
    Middle,
    /// The first packet of the pack is whole: it has begun.
    AfterAPacket,
    /// In the middle of what a push is answered.
    Report,
    /// The server has closed the kept connection when the request came on it, without an answer, and the request goes once more.
    /// The new connection is silent from its beginning (through a proxy: from the question for a tunnel on). Over http it is
    /// made all the same, and the server has the request: it may be counting.
    Again,
}

/// How the server is reached.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Via {
    Http,
    /// The answer comes in chunks, and the server stops between two.
    Chunks,
    Https,
    HttpsChunks,
    Ssh,
    /// https in a proxy's tunnel.
    Proxy,
}

const VIA_ALL: &[Via] = &[Via::Http, Via::Chunks, Via::Https, Via::HttpsChunks, Via::Ssh];

#[derive(Clone, Copy, Debug)]
struct Row {
    at: At,
    via: Via,
    operation: &'static str,
}

impl Row {
    fn all() -> Vec<Row> {
        const ALL: &[&str] = &["fetch", "clone", "push", "test connection"];
        const READS: &[&str] = &["fetch", "clone", "test connection"];
        let table: &[(At, &[Via], &[&'static str])] = &[
            (At::Middle, &[Via::Http, Via::Ssh], ALL),
            (At::Middle, &[Via::Chunks], READS),
            (At::Middle, &[Via::Https, Via::HttpsChunks], &["fetch", "clone"]),
            (At::Report, &[Via::Chunks], &["push"]),
            (At::Connect, &[Via::Http, Via::Ssh], ALL),
            (At::Handshake, &[Via::Https], ALL),
            (At::AfterTls, &[Via::Https], ALL),
            (At::Request, &[Via::Http, Via::Ssh], ALL),
            (At::OneByteLater, VIA_ALL, &["fetch"]),
            (At::AfterAPacket, VIA_ALL, &["fetch"]),
            (At::BeforeThePack, VIA_ALL, &["fetch"]),
            (At::BeforeThePack, &[Via::Http], &["push"]),
            (At::Again, &[Via::Https, Via::Http], &["fetch", "clone"]),
            (At::Again, &[Via::Proxy], &["fetch"]),
        ];
        let rows = table.iter().flat_map(|&(at, ways, operations)| {
            ways.iter().flat_map(move |&via| operations.iter().map(move |&operation| Row { at, via, operation }))
        });
        // (WinHTTP goes to a server on this computer without the proxy)
        rows.filter(|row| cfg!(not(windows)) || (row.at, row.via) != (At::Again, Via::Proxy)).collect()
    }

    /// A push over http whose server stops reading: on Windows its buffers took more bytes for up to 1.7 s, whatever the limit,
    /// and the limit begins after the last of them. That is within the first MB, of which the progress tells nothing. So the
    /// limit is longer here. On a Mac they are 5 s, once, whatever the limit (tried with 8, 12
    /// and 20 s), so that twice the limit is allowed for this row: a second wait doesn't fit into that either.
    fn sends(self) -> bool {
        self.at == At::Middle && self.via == Via::Http && self.operation == "push"
    }

    /// The server may be at work for as long as that takes: only a cancel ends the wait, as with Git.
    fn has_no_limit(self) -> bool {
        self.at == At::BeforeThePack || (self.at == At::Again && self.via == Via::Http)
    }

    fn limit(self) -> Duration {
        Duration::from_secs(if self.sends() { 8 } else { 3 })
    }
}

impl std::fmt::Display for Row {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} {:?} {}", self.at, self.via, self.operation)
    }
}

/// Much longer than the limits below, also on a busy machine: what still waits then has no limit.
const NO_END: Duration = Duration::from_secs(30);

/// What the servers have (`a.git`) has one commit, and `work` has one more, large enough not to fit the connection's buffers;
/// `large.git` has that too.
fn repositories() -> PathBuf {
    made_once("silent", |folder| {
        let made = Scratch::new("silent_made");
        let work = made.work("work");
        commit(&work, "served.txt", "served", "served");
        let push = |name: &str| {
            let bare = folder.join(name);
            run_git(folder, &["init", "--quiet", "--bare", "--initial-branch=main", name]);
            run_git(&work, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
        };
        push("a.git");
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
        push("large.git");
        copy_all(&work, &folder.join("work"));
        copy_all(&made.work("reader"), &folder.join("reader"));
    })
}

/// Probe, not for joining.
mod probe {
    use sgd_core::probe_marks::{Mark, beside};
    use std::io::Write;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::{JoinHandle, sleep, spawn};
    use std::time::{Duration, Instant, SystemTime};

    pub struct Seen {
        pub row: String,
        pub took: Duration,
        pub steps: Vec<Mark>,
        pub cancelled: (Instant, Instant, SystemTime),
        pub ended: Instant,
    }

    /// How long each round of a canary took.
    type Rounds = (String, Vec<Duration>);

    pub struct Canaries {
        stop: Arc<AtomicBool>,
        threads: Vec<JoinHandle<Rounds>>,
    }

    impl Canaries {
        pub fn begin(root: &Path) -> Canaries {
            let stop = Arc::new(AtomicBool::new(false));
            let mut threads = Vec::new();
            let until = stop.clone();
            threads.push(spawn(move || {
                let mut rounds = Vec::new();
                while !until.load(Ordering::Relaxed) {
                    let begun = Instant::now();
                    sleep(Duration::from_millis(5));
                    let took = begun.elapsed();
                    if took > Duration::from_millis(30) {
                        beside(begun, format!("CANARY processor: 5 ms of sleep took {took:?}"));
                    }
                    rounds.push(took);
                }
                ("processor (5 ms of sleep)".to_string(), rounds)
            }));
            // (the disk of the tests, and the job's other one)
            let other = std::env::var_os("RUNNER_TEMP").map(std::path::PathBuf::from);
            for (name, root) in [("the tests' disk", Some(root.to_path_buf())), ("the job's temp disk", other)] {
                let Some(root) = root else { continue };
                let until = stop.clone();
                threads.push(spawn(move || {
                    let folder = root.join(format!("sgd-canary-{}", std::process::id()));
                    std::fs::create_dir_all(&folder).unwrap();
                    let file = folder.join("file");
                    let mut rounds = Vec::new();
                    while !until.load(Ordering::Relaxed) {
                        let begun = Instant::now();
                        let (mut made, mut written, mut closed) = Default::default();
                        let answer = std::fs::File::create(&file).and_then(|mut opened| {
                            made = begun.elapsed();
                            opened.write_all(&[7; 4096])?;
                            written = begun.elapsed();
                            drop(opened);
                            closed = begun.elapsed();
                            std::fs::remove_file(&file)
                        });
                        let took: Duration = begun.elapsed();
                        if took > Duration::from_millis(30) || answer.is_err() {
                            let (made, written, closed): (Duration, Duration, Duration) = (made, written, closed);
                            beside(
                                begun,
                                format!(
                                    "CANARY {name}: made {made:?}, written {written:?}, closed {closed:?}, removed \
                                     {took:?} {answer:?}"
                                ),
                            );
                        }
                        rounds.push(took);
                        sleep(Duration::from_millis(20));
                    }
                    let _ = std::fs::remove_dir_all(&folder);
                    (format!("{name}, {}", folder.display()), rounds)
                }));
            }
            Canaries { stop, threads }
        }

        pub fn end(self) -> Vec<Rounds> {
            self.stop.store(true, Ordering::Relaxed);
            self.threads.into_iter().map(|thread| thread.join().unwrap()).collect()
        }
    }

    fn millis(at: Instant, zero: Instant) -> f64 {
        match at.checked_duration_since(zero) {
            Some(after) => after.as_secs_f64() * 1e3,
            None => -(zero.duration_since(at).as_secs_f64() * 1e3),
        }
    }

    fn clock(at: SystemTime) -> String {
        let seconds = at.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs_f64() % 86400.0;
        let (hours, rest) = ((seconds / 3600.0) as u32, seconds % 3600.0);
        format!("{hours:02}:{:02}:{:06.3}", (rest / 60.0) as u32, rest % 60.0)
    }

    pub fn report(canaries: Vec<Rounds>, mut rows: Vec<Seen>) {
        let mut beside = sgd_core::probe_marks::all_beside();
        beside.sort_by_key(|span| span.0);
        let mut said = format!("MARKS| a run of {} rows ended at {} UTC\n", rows.len(), clock(SystemTime::now()));
        for (name, mut rounds) in canaries {
            rounds.sort_unstable();
            let slow = rounds.iter().filter(|took| **took > Duration::from_millis(30)).count();
            let (middle, last) = (rounds.get(rounds.len() / 2), rounds.last());
            said += &format!(
                "MARKS| canary {name}: {} rounds, median {middle:?}, longest {last:?}, {slow} over 30 ms\n",
                rounds.len()
            );
        }
        rows.sort_by_key(|row| row.cancelled.0);
        for Seen { row, took, steps, cancelled: (before, after, at), ended } in rows {
            let zero = before;
            let noticed = steps.iter().find(|(_, what)| what.contains("THERE IS ONE")).map(|(at, _)| millis(*at, zero));
            let is_slow = took > Duration::from_millis(90);
            said += &format!(
                "MARKS| {}{row}: {took:?} after the cancel at {} UTC; cancel() itself {:.1} ms, noticed after {noticed:.1?} ms\n",
                if is_slow { "SLOW " } else { "" },
                clock(at),
                millis(after, before)
            );
            if !is_slow {
                continue;
            }
            for (at, what) in steps.iter().filter(|(at, _)| millis(*at, zero) > -60.0) {
                said += &format!("MARKS|     {:9.1} ms  {what}\n", millis(*at, zero));
            }
            said += &format!("MARKS|     {:9.1} ms  the operation has returned\n", millis(ended, zero));
            for (begun, done, what) in beside.iter().filter(|(begun, done, _)| *done >= zero && *begun <= ended) {
                said += &format!(
                    "MARKS|       beside {:9.1} to {:9.1} ms  {what}\n",
                    millis(*begun, zero),
                    millis(*done, zero)
                );
            }
        }
        print!("{said}");
        if let Some(file) = std::env::var_os("SGD_PROBE_MARKS") {
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(file).unwrap();
            file.write_all(said.as_bytes()).unwrap();
        }
    }
}

struct Ended {
    error: anyhow::Error,
    /// From the server stopping, or from the cancel, to the operation's end. Of a push the time begins with the last bytes that
    /// went, when that is later: what a server doesn't read any more still fills the buffers on the way to it, and the limit is
    /// for the time in which nothing goes.
    took: Duration,
    /// The same to the moment at which the wait heard of the cancel (`None`: it ended without).
    heard: Option<Duration>,
    /// How much later that was.
    later: Duration,
    /// What it left behind.
    left: Vec<String>,
    /// Where the server stopped, in its words.
    stopped: String,
    /// The operation's steps; before and after `cancel()`; its end.
    steps: Vec<sgd_core::probe_marks::Mark>,
    cancelled: Option<(Instant, Instant, std::time::SystemTime)>,
    ended: Instant,
}

/// Runs a row; with `cancel_after`, cancels that long after the server has stopped. An operation that does not
/// end by itself is cancelled after `NO_END`, so that the next row has its turn; that is a failure with that time.
fn run(row: Row, limit: Duration, cancel_after: Option<Duration>) -> Ended {
    let Row { at, via, operation } = row;
    let name = row.to_string().replace(' ', "_");
    let scratch = Scratch::new(&format!("silent_{name}"));
    let secure = matches!(via, Via::Https | Via::HttpsChunks | Via::Proxy);
    let tls = init().root.join("tls");
    let (cert, key) = (tls.join("cert.pem"), tls.join("key.pem"));
    let word = match at {
        At::Connect | At::Handshake => "connect",
        At::AfterTls => "tls",
        At::Request => "request",
        At::Again => "again",
        _ => "middle",
    };
    let place = match at {
        At::BeforeThePack => "before",
        At::OneByteLater => "further",
        At::AfterAPacket => "after",
        _ => "inside",
    };
    // (a fetch and a clone over SSH stop in a large pack, so that much has gone before)
    let is_large = at == At::Middle && via == Via::Ssh && operation != "push";
    let server = if via == Via::Ssh && at != At::Connect {
        let mut args = vec!["--stall-at", word, "--stall-place", place];
        if operation == "test connection" {
            args.push("--stall-early");
        } else if is_large {
            args.extend(["--stall-after", "1048576"]);
        }
        harness::ssh_backend(&format!("stall-{name}"), &args)
    } else {
        let git_text = init().server_git.to_str().unwrap().to_string();
        let mut args = vec!["--mode", "stall", "--at", word, "--place", place, "--git", &git_text];
        if operation == "test connection" {
            args.extend(["--middle-of", "advertisement"]);
        } else if operation == "push" && at != At::Middle {
            args.extend(["--middle-of", "report"]);
        }
        if matches!(via, Via::Chunks | Via::HttpsChunks) {
            args.push("--chunked");
        }
        if secure && at != At::Handshake {
            args.extend(["--cert", cert.to_str().unwrap(), "--key", key.to_str().unwrap()]);
        }
        harness::fixture(&format!("stall-{name}"), &args)
    };

    let made = repositories();
    // (only what the row uses: with a copy of `work` for each row the table wrote a GB)
    let folder = scratch.path(if operation == "push" { "work" } else { "reader" });
    if operation != "clone" {
        copy_all(&made.join(folder.file_name().unwrap()), &folder);
    }
    let served = if is_large { "large.git" } else { "a.git" };
    copy_all(&made.join(served), &server.root.join("a.git"));
    let scheme = match via {
        Via::Ssh => "ssh",
        Via::Https | Via::HttpsChunks | Via::Proxy => "https",
        Via::Http | Via::Chunks => "http",
    };
    let user = if via == Via::Ssh { "git@" } else { "" };
    let url = format!("{scheme}://{user}127.0.0.1:{}/a.git", server.port);
    let profile = (via == Via::Ssh).then(|| {
        let folder = init().root.join("home/.ssh");
        std::fs::create_dir_all(&folder).unwrap();
        let key = init().servers.host_public_key(false);
        // (a line for each server: other rows run beside this one)
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(folder.join("known_hosts")).unwrap();
        file.write_all(format!("[127.0.0.1]:{} {key}\n", server.port).as_bytes()).unwrap();
        GitAuthentication {
            kind: GitAuthenticationKind::OpenSshKey,
            client_path: None,
            key_path: Some(init().servers.keys.ed25519.to_string_lossy().into_owned()),
        }
    });
    let profiles = profile.clone().map(|profile| HashMap::from([("origin".to_string(), profile)]));
    if operation != "clone" {
        run_git(&folder, &["remote", "add", "origin", &url]);
    }
    let proxy = (via == Via::Proxy).then(|| harness::proxy(&format!("stall-{name}"), &["--silent-after-an-end"]));
    if let Some(proxy) = &proxy {
        run_git(&folder, &["config", "http.proxy", &format!("http://127.0.0.1:{}", proxy.port)]);
    }
    let silent = proxy.as_ref().unwrap_or(&server);

    let git = harness::git(harness::engine_variables());
    if secure {
        git.trust_certificate("127.0.0.1", server.port, &harness::der_of(&cert));
    }
    git.set_network_timeouts(limit, limit);
    let cancel = Cancel::new();
    let done = std::sync::atomic::AtomicBool::new(false);
    // (told after each part of the pack that went)
    let went = std::cell::Cell::new(None);
    let progress = |progress: Progress| {
        if progress.phase == "Writing objects" {
            went.set(Some(Instant::now()));
        }
    };
    let at_cancel = Mutex::new(None);
    let (result, ended, stopped) = std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                if silent.log_lines().iter().any(|line| line.starts_with("STALL")) {
                    let stopped = Instant::now();
                    let wait = cancel_after.unwrap_or(NO_END);
                    while !done.load(std::sync::atomic::Ordering::Relaxed) {
                        if stopped.elapsed() > wait {
                            heard::listen();
                            let cancelled = Instant::now();
                            cancel.cancel();
                            *at_cancel.lock().unwrap() =
                                Some((cancelled, Instant::now(), std::time::SystemTime::now()));
                            return Some(if cancel_after.is_some() { cancelled } else { stopped });
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    return Some(stopped);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            None
        });
        heard::take();
        sgd_core::probe_marks::begin();
        let result = match operation {
            "fetch" => git.open(&folder).and_then(|at| git.fetch(&at, &cancel, profiles.as_ref())),
            "clone" => git.clone_repository(&url, &scratch.path("copy"), &cancel, profile.as_ref()).map(drop),
            "push" => git.open(&folder).and_then(|at| {
                git.push_with_progress(&at, "main", Some("origin"), Some(&progress), &cancel, profiles.as_ref())
            }),
            _ => git.open(&folder).and_then(|at| git.check_remote(&at, "origin", &cancel, profile.as_ref())),
        };
        let ended = Instant::now();
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        (result, ended, watcher.join().unwrap())
    });
    let error = result.expect_err("the server never finishes");
    let log = silent.log_lines();
    let stopped = stopped.unwrap_or_else(|| panic!("{row}: the server did not get there: {error:#}: {log:?}"));
    let begins = went.get().filter(|_| cancel_after.is_none()).map_or(stopped, |went| went.max(stopped));
    Ended {
        error,
        took: ended.saturating_duration_since(begins),
        heard: heard::take().map(|heard| heard.saturating_duration_since(begins)),
        later: begins - stopped,
        left: left_behind(&scratch),
        stopped: log.into_iter().find(|line| line.starts_with("STALL")).unwrap_or_default(),
        steps: sgd_core::probe_marks::take(),
        cancelled: at_cancel.into_inner().unwrap(),
        ended,
    }
}

/// What a fetch or a clone that didn't finish has left: the folder of the clone, its private one, and half packs.
fn left_behind(scratch: &Scratch) -> Vec<String> {
    let names = |folder: PathBuf| -> Vec<String> {
        let entries = std::fs::read_dir(folder).into_iter().flatten().map(Result::unwrap);
        entries.map(|entry| entry.file_name().into_string().unwrap()).collect()
    };
    let mut left = names(scratch.dir.clone());
    left.retain(|name| name != "work" && name != "reader");
    left.extend(names(scratch.path("reader/.git/objects/pack")).into_iter().filter(|name| !name.starts_with("pack-")));
    left
}

/// Ends the program as a failure when one operation takes longer than any time limit in it can explain and doesn't hear a cancel
/// either, and says which and what ended before: a wait without an end must not look like a slow test. (The servers end with this process.)
struct EndsIn2Minutes(std::sync::mpsc::Sender<()>);

impl EndsIn2Minutes {
    fn begin(what: String, ended_before: Arc<Mutex<Vec<String>>>) -> EndsIn2Minutes {
        let (alive, ended) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            if ended.recv_timeout(Duration::from_secs(120)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                let before = ended_before.lock().unwrap().join("\n");
                let said = format!("{before}\nFAILED: {what} has not ended after 2 minutes\n");
                // (not with `eprintln`: the test program collects that, and it would go with the exit)
                let _ = std::io::stderr().write_all(said.as_bytes());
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

fn table(cancel_it: bool) {
    if !harness::enabled() {
        println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
        return;
    }
    let _serial = serial();
    let (wrong, ended) = (Mutex::new(Vec::new()), Arc::new(Mutex::new(Vec::new())));
    let seen = Mutex::new(Vec::new());
    let rows = Row::all();
    // (before the first row's two minutes begin)
    repositories();
    let check = |row: &Row, limit: Duration| {
        // (where the limit doesn't count, twice its time goes by before the cancel)
        let cancel_after = match (cancel_it, row.has_no_limit()) {
            (true, _) => Some(Duration::from_millis(200)),
            (false, true) => Some(limit * 2),
            (false, false) => None,
        };
        let whole = Instant::now();
        let guard = EndsIn2Minutes::begin(format!("{row}, with Cancel: {cancel_it}"), ended.clone());
        let Ended { error, took, heard, later, left, stopped, steps, cancelled, ended: at } =
            run(*row, limit, cancel_after);
        if cancel_it && let Some(cancelled) = cancelled {
            seen.lock().unwrap().push(probe::Seen { row: row.to_string(), took, steps, cancelled, ended: at });
        }
        drop(guard);
        // (a push that is cut off while it sends may have reached the server: a type of its own)
        let end = push_unsure(&error).map(|unsure| &unsure.end);
        // (A fetch and a clone answer when their half pack or their folder is gone. On GitHub's Windows machines the disk stood still
        // for up to 1.8 s, whoever used it, and closing or removing a file took that long. The other operations write nothing, and close
        // the connection in the same way, so that a wait there shows in them.)
        let tidies = matches!(row.operation, "fetch" | "clone");
        let right = if cancel_after.is_some() {
            (is_cancelled(&error) || end == Some(&PushEnd::Cancelled))
                && heard.unwrap_or(took) < Duration::from_secs(1)
                && took < Duration::from_secs(if tidies { 5 } else { 1 })
        } else {
            // (one limit, not one for each step that waits: less than twice as long, but where the row sends)
            let more = match row.sends() {
                true => limit,
                false if tidies => limit * 5 / 6,
                false => limit / 2,
            };
            (timed_out(&error).is_some() || matches!(end, Some(PushEnd::TimedOut(..)))) && took < limit + more
        };
        let said = format!(
            "{row}: {took:?}, heard after {heard:?} (bytes went for {later:?} before that; with its preparation {:?}) {stopped}: \
             {error:#}",
            whole.elapsed()
        );
        println!("{said}");
        ended.lock().unwrap().push(said);
        if !right || !left.is_empty() {
            let said = format!("{row}: {took:?}, heard after {heard:?}, left behind {left:?}: {stopped}: {error:#}");
            wrong.lock().unwrap().push(said);
        }
    };
    if cancel_it {
        let canaries = probe::Canaries::begin(&init().root);
        side_by_side(&rows, |row| check(row, Duration::from_secs(8)));
        probe::report(canaries.end(), seen.into_inner().unwrap());
    } else {
        // (the limit is one for the whole process, as libgit2 has it: a row with another one doesn't run beside these)
        let (alone, together): (Vec<_>, Vec<_>) = rows.iter().copied().partition(|row| row.sends());
        side_by_side(&together, |row| check(row, row.limit()));
        side_by_side(&alone, |row| check(row, row.limit()));
    }
    let wrong = wrong.into_inner().unwrap();
    assert_eq!(ended.lock().unwrap().len(), rows.len());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_silent_server_ends_every_operation_at_the_time_limit() {
    table(false);
}

#[test]
fn cancel_ends_a_wait_on_a_silent_server_at_once() {
    // (100 ms is the promise, the limits in `table` are for a busy machine; it was the read limit, 120 s in the app)
    table(true);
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
