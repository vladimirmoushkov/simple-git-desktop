//! A server that limits requests (429, `Retry-After`) and `http.maxRetries`, `http.retryAfter` and `http.maxRetryTime`, with Git
//! 2.56.1 as the twin: how often the first question is asked, how far apart, and what is never asked again.
//!
//! Gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, on 127.0.0.1 only, like `native_transport.rs`.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{PASSWORD, Scratch, USER, run_git, serial};
use sgd_core::{
    Cancel, CredentialStore, Git, Progress, SaveOutcome, SignInReason, StoredCredential, is_cancelled, needs_sign_in,
};
use std::cell::RefCell;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
    };
}

const REPOSITORY: &str = "r";
/// The first question.
const GET: &str = "GET";

/// One answer the front gives itself: the status and more header lines.
type Turn = (&'static str, String);

/// The front lets this one through.
fn passed() -> Turn {
    ("passed", String::new())
}

fn limited(retry_after: &str) -> Turn {
    ("429 Too Many Requests", format!("Retry-After: {retry_after}\r\n"))
}

fn limited_without_a_header() -> Turn {
    ("429 Too Many Requests", String::new())
}

#[derive(Debug, Clone)]
struct Request {
    method: String,
    /// The status the front gave, or `passed`.
    answer: String,
    signed_in: bool,
    at: Instant,
}

/// Stands before a server of the harness: it answers the first requests of the method `turned_away` as planned and passes the
/// others on, each on a connection of its own.
struct Front {
    port: u16,
    seen: Arc<Mutex<Vec<Request>>>,
}

impl Front {
    fn new(backend: u16, turned_away: &'static str, plan: Vec<Turn>) -> Front {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen: Arc<Mutex<Vec<Request>>> = Arc::default();
        let (kept, plan) = (seen.clone(), Arc::new(Mutex::new(plan.into_iter())));
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let (kept, plan) = (kept.clone(), plan.clone());
                std::thread::spawn(move || serve(client, backend, turned_away, &kept, &plan));
            }
        });
        Front { port, seen }
    }

    fn address(&self) -> String {
        format!("http://127.0.0.1:{}/{REPOSITORY}.git", self.port)
    }

    fn requests(&self, method: &str) -> Vec<Request> {
        self.seen.lock().unwrap().iter().filter(|request| request.method == method).cloned().collect()
    }

    fn answers(&self, method: &str) -> Vec<String> {
        self.requests(method).into_iter().map(|request| request.answer).collect()
    }
}

/// The lines of a head, with `Connection: close` for whatever it said about that.
fn head_of(reader: &mut BufReader<TcpStream>) -> Vec<String> {
    let lines = reader.by_ref().lines().map_while(Result::ok);
    let mut head: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
    head.retain(|line| !line.to_ascii_lowercase().starts_with("connection:"));
    if !head.is_empty() {
        head.push("Connection: close".into());
    }
    head
}

fn serve(
    mut client: TcpStream,
    backend: u16,
    turned_away: &str,
    seen: &Mutex<Vec<Request>>,
    plan: &Mutex<std::vec::IntoIter<Turn>>,
) {
    let mut reader = BufReader::new(client.try_clone().unwrap());
    let head = head_of(&mut reader);
    let Some(method) = head.first().and_then(|line| line.split(' ').next()).map(str::to_string) else { return };
    let turn = if method == turned_away { plan.lock().unwrap().next() } else { None };
    seen.lock().unwrap().push(Request {
        answer: turn.as_ref().map_or("passed", |(status, _)| status.split(' ').next().unwrap()).to_string(),
        signed_in: head.iter().any(|line| line.to_ascii_lowercase().starts_with("authorization:")),
        method,
        at: Instant::now(),
    });
    if let Some((status, more)) = turn.filter(|turn| *turn != passed()) {
        let _ = client
            .write_all(format!("HTTP/1.1 {status}\r\n{more}Content-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
        // (what the client still sends is read, so that closing does not take the answer away from it)
        let _ = client.shutdown(Shutdown::Write);
        let _ = client.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = std::io::copy(&mut reader, &mut std::io::sink());
        return;
    }
    let Ok(mut server) = TcpStream::connect(("127.0.0.1", backend)) else { return };
    let _ = server.write_all((head.join("\r\n") + "\r\n\r\n").as_bytes());
    let mut to_the_server = server.try_clone().unwrap();
    let body = std::thread::spawn(move || {
        let _ = std::io::copy(&mut reader, &mut to_the_server);
    });
    let mut answer = BufReader::new(server);
    let mut head = head_of(&mut answer);
    // (100 Continue stands before the answer)
    while head.first().is_some_and(|line| line.contains(" 100 ")) {
        let _ = client.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        head = head_of(&mut answer);
    }
    let _ = client.write_all((head.join("\r\n") + "\r\n\r\n").as_bytes());
    let _ = std::io::copy(&mut answer, &mut client);
    let _ = client.shutdown(Shutdown::Both);
    let _ = body.join();
}

/// An engine that finds the `sh` of Git for Windows, which the harness hides from the others.
fn engine_with_a_shell() -> Git {
    let folder = |name: &str| Some((name.to_string(), std::env::var(name).ok()?));
    harness::git(
        harness::engine_variables().into_iter().chain(["ProgramFiles", "LOCALAPPDATA"].into_iter().filter_map(folder)),
    )
}

fn engine(more: &[(&str, &str)]) -> Git {
    let mut variables = harness::engine_variables();
    // (the hooks of these tests need the `sh` of Git for Windows, which is looked for in these two places)
    if cfg!(windows) {
        for (name, value) in &mut variables {
            *value = std::env::var(&*name).unwrap_or_default();
        }
    }
    variables.extend(more.iter().map(|(name, value)| (name.to_string(), value.to_string())));
    harness::git(variables)
}

/// A checkout whose `origin` is `address` and holds nothing of it yet, with `settings` in its configuration.
fn repository(scratch: &Scratch, name: &str, address: &str, settings: &str) -> PathBuf {
    let work = scratch.work(name);
    run_git(&work, &["remote", "add", "origin", address]);
    let file = work.join(".git").join("config");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text + settings).unwrap();
    work
}

fn bare_of(server: &harness::Server) -> PathBuf {
    server.root.join(format!("{REPOSITORY}.git"))
}

/// A repository with a commit that `Scratch::work` does not have: a fetch has something to transfer.
fn source_of(scratch: &Scratch) -> PathBuf {
    let source = scratch.work("source");
    harness::commit(&source, "s.txt", "s\n", "the server's");
    source
}

/// Fills the server's repository from `work`, not over the front.
fn publish(server: &harness::Server, work: &Path) {
    let bare = server.bare(REPOSITORY);
    run_git(work, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
}

/// Runs `body` with `settings` in the person's own configuration, which a clone reads.
fn with_the_persons<T>(settings: &str, body: impl FnOnce() -> T) -> T {
    struct Restore(PathBuf, String);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = std::fs::write(&self.0, &self.1);
        }
    }
    let global = harness::init().root.join("home").join(".gitconfig");
    let before = std::fs::read_to_string(&global).unwrap();
    std::fs::write(&global, format!("{before}{settings}")).unwrap();
    let _restore = Restore(global, before);
    body()
}

/// How it ends, without the words each side has for it.
fn end_of(done: bool, said: &str) -> String {
    let after = |words: &str| said.split(words).nth(1).map(|rest| rest.lines().next().unwrap_or("").trim().to_string());
    if done {
        "done".into()
    } else if let Some(when) = after(", please try again ") {
        format!("again {when}")
    } else if let Some(wrong) = after("bad numeric config value ") {
        // (Git names the file too; the engine goes on: "Nothing was sent ...")
        let wrong = wrong.split(". Nothing").next().unwrap().replace(" in file .git/config", "");
        format!("bad number {}", wrong.to_ascii_lowercase())
    } else if said.contains("maxRetryTime") {
        "too long".into()
    } else {
        // (the port in the address may have the same digits)
        let words: Vec<&str> = said.split_whitespace().filter(|word| !word.contains("://")).collect();
        for status in ["429", "503"] {
            if words.iter().any(|word| word.contains(status)) {
                return status.into();
            }
        }
        said.into()
    }
}

#[test]
fn the_first_question_is_asked_again_as_git_asks_it() {
    gated!();
    let scratch = Scratch::new("http_retries");
    let server = harness::backend("retries", &[]);
    publish(&server, &source_of(&scratch));
    let three = "[http]\nmaxRetries = 3\n";
    let on = |more: &str| format!("{three}{more}");
    let r = limited;
    let none = limited_without_a_header;
    let past = "Sun, 06 Nov 1994 08:49:37 GMT";
    type Case<'a> = (&'a str, String, &'a [(&'a str, &'a str)], Vec<Turn>);
    let cases: Vec<Case<'_>> = vec![
        ("no setting", String::new(), &[], vec![r("0")]),
        ("no setting, and a wait", String::new(), &[], vec![r("5")]),
        ("0", "[http]\nmaxRetries = 0\n".into(), &[], vec![r("0")]),
        ("once is not enough", on(""), &[], vec![r("0")]),
        ("twice", on(""), &[], vec![none(), none()]),
        ("three times", on(""), &[], vec![r("0"), r("0"), r("0")]),
        ("three times, and a time at the end", on(""), &[], vec![r("0"), r("0"), r("7")]),
        ("1 is the first one only", "[http]\nmaxRetries = 1\n".into(), &[], vec![r("0")]),
        ("a second", on(""), &[], vec![r("1")]),
        ("a second, from the setting", on("retryAfter = 1\n"), &[], vec![none()]),
        ("a date that is past, and the setting", on("retryAfter = 1\n"), &[], vec![r(past)]),
        ("the server's time counts before the setting", on("retryAfter = 9\n"), &[], vec![r("1")]),
        ("no wait is made up", on("retryAfter = -1\n"), &[], vec![none()]),
        ("no wait is made up, the server's counts", on("retryAfter = -1\n"), &[], vec![r("1")]),
        ("longer than the usual limit", on(""), &[], vec![r("301")]),
        ("longer than the limit", on("maxRetryTime = 1\n"), &[], vec![r("2")]),
        ("as long as the limit", on("maxRetryTime = 1\n"), &[], vec![r("1")]),
        ("the setting is longer than the limit", on("retryAfter = 2\nmaxRetryTime = 1\n"), &[], vec![none()]),
        ("no wait at all is allowed", on("maxRetryTime = -1\n"), &[], vec![none()]),
        ("a date far ahead", on(""), &[], vec![r("Fri, 31 Dec 9999 23:59:59 GMT")]),
        ("a number without an end", on("retryAfter = 1\n"), &[], vec![r(&"9".repeat(40))]),
        ("no number and no date", on("retryAfter = 1\n"), &[], vec![r("tomorrow")]),
        ("the last header counts", on(""), &[], vec![("429 X", "Retry-After: 9\r\nretry-after: 1\r\n".into())]),
        ("below zero", "[http]\nmaxRetries = -1\n".into(), &[], vec![r("0"), r("0")]),
        ("another status", on(""), &[], vec![("503 Busy", "Retry-After: 0\r\n".into())]),
        ("another status after it", on(""), &[], vec![r("0"), ("503 Busy", String::new())]),
        ("no number", "[http]\nmaxRetries = many\n".into(), &[], vec![]),
        ("no number, then one", "[http]\nmaxRetries = many\nmaxRetries = 3\n".into(), &[], vec![]),
        ("too large", on("maxRetryTime = 4294967296\n"), &[], vec![]),
        ("the variable", String::new(), &[("GIT_HTTP_MAX_RETRIES", "2")], vec![r("0"), r("0")]),
        ("the variable before the setting", on(""), &[("GIT_HTTP_MAX_RETRIES", "0")], vec![r("0")]),
        ("a variable that is no number", on(""), &[("GIT_HTTP_MAX_RETRIES", "2k")], vec![r("0"), r("0")]),
        ("the variable for the wait", on(""), &[("GIT_HTTP_RETRY_AFTER", "1")], vec![none()]),
        ("the variable for the limit", on(""), &[("GIT_HTTP_MAX_RETRY_TIME", "0")], vec![r("1")]),
        (
            "for the address, before the general one",
            "[http \"http://127.0.0.1:{port}/\"]\nmaxRetries = 2\n[http]\nmaxRetries = 0\n".into(),
            &[],
            vec![r("0")],
        ),
        ("for another address", "[http \"http://127.0.0.2/\"]\nmaxRetries = 3\n".into(), &[], vec![r("0")]),
    ];
    let mut failures = Vec::new();
    for (index, (name, settings, variables, plan)) in cases.iter().enumerate() {
        let mut sides = Vec::new();
        for side in ["git", "ours"] {
            let front = Front::new(server.port, GET, plan.clone());
            let settings = settings.replace("{port}", &front.port.to_string());
            let work = repository(&scratch, &format!("{side}-{index}"), &front.address(), &settings);
            let (done, said) = if side == "git" {
                let mut command = harness::oracle_command(&work);
                let output = command.args(["fetch"]).envs(variables.iter().copied()).output().unwrap();
                (output.status.success(), String::from_utf8_lossy(&output.stderr).into_owned())
            } else {
                let git = engine(variables);
                match git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None) {
                    Ok(()) => (true, String::new()),
                    Err(error) => (false, format!("{error:#}")),
                }
            };
            assert!(!said.contains("first question"), "{name}, {side}: {said}");
            assert_eq!(front.requests("POST").is_empty(), !done, "{name}, {side}: {said}");
            let asked = front.requests(GET);
            let waits: Vec<u64> = asked.windows(2).map(|two| (two[1].at - two[0].at + SLACK).as_secs()).collect();
            let answers: Vec<String> = asked.into_iter().map(|request| request.answer).collect();
            sides.push(((answers, waits, end_of(done, &said)), said));
        }
        // (Git writes two of its errors where the engine writes one: the plain status says no more)
        if sides[0].0 != sides[1].0 {
            failures.push(format!("{name}:\n  Git:  {:?}\n  ours: {:?}", sides[0], sides[1]));
        }
    }
    assert!(failures.is_empty(), "{} of {}\n{}", failures.len(), cases.len(), failures.join("\n"));
}

/// What a request takes at most, on top of the wait before it.
const SLACK: Duration = Duration::from_millis(20);

/// Whichever operation asks: it begins again, says so, and holds nothing while it waits.
#[test]
fn a_wait_holds_nothing_and_every_operation_goes_on_after_it() {
    gated!();
    let scratch = Scratch::new("http_retries_operations");
    let server = harness::backend("retries-operations", &[]);
    let source = source_of(&scratch);
    let settings = "[http]\nmaxRetries = 3\n";
    for operation in ["fetch", "pull", "push", "push with its tags", "check", "clone"] {
        publish(&server, &source);
        let front = Front::new(server.port, GET, vec![limited("1")]);
        let git = engine_with_a_shell();
        let (parent, target) = (scratch.path("clones"), scratch.path("clones").join("c"));
        let work = scratch.path(&format!("work-{}", operation.replace(' ', "-")));
        if operation == "clone" {
            std::fs::create_dir(&parent).unwrap();
        } else {
            run_git(&scratch.dir, &["clone", "--quiet", bare_of(&server).to_str().unwrap(), work.to_str().unwrap()]);
            run_git(&work, &["remote", "set-url", "origin", &front.address()]);
            run_git(&work, &["config", "http.maxRetries", "3"]);
        }
        let location = (operation != "clone").then(|| git.open(&work).unwrap());
        let said = RefCell::new(Vec::new());
        let report = |progress: Progress| {
            if progress.phase.contains("attempt") {
                assert!(progress.can_cancel, "{operation}");
                let waits = progress.phase.contains("asks to wait");
                match &location {
                    _ if !waits => {}
                    Some(location) => assert!(!git.write_in_progress(location), "{operation}: the lock is held"),
                    None => assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 0, "a folder during the wait"),
                }
                said.borrow_mut().push(progress.phase);
            }
        };
        let cancel = Cancel::new();
        if operation.starts_with("push") {
            harness::commit(&work, "b.txt", "b\n", "two");
            harness::write_hook(&work.join(".git"), "pre-push", "#!/bin/sh\necho ran >> hook-ran\n");
            if operation.ends_with("tags") {
                run_git(&work, &["config", "push.followTags", "true"]);
                run_git(&work, &["tag", "-a", "-m", "t", "v1"]);
            }
        }
        let done = match (operation, &location) {
            ("fetch", Some(location)) => git.fetch_with_progress(location, Some(&report), &cancel, None),
            ("pull", Some(location)) => git.pull_with_progress(location, Some(&report), &cancel, None),
            ("check", Some(location)) => git.check_remote(location, "origin", &cancel, None),
            (_, Some(location)) => git.push_with_progress(location, "main", None, Some(&report), &cancel, None),
            (_, None) => with_the_persons(settings, || {
                git.clone_repository_with_progress(&front.address(), &target, Some(&report), &cancel, None).map(|_| ())
            }),
        };
        done.unwrap_or_else(|error| panic!("{operation}: {error:#}"));
        assert_eq!(front.answers(GET)[..2], ["429", "passed"], "{operation}");
        let asked = front.requests(GET);
        assert!(asked[1].at - asked[0].at >= Duration::from_millis(990), "{operation}: it did not wait");
        if operation != "check" {
            let lines = ["The server asks to wait 1 s; attempt 2 of 3", "Connecting; attempt 2 of 3"];
            let said = said.borrow();
            assert_eq!(said[..2], lines, "{operation}");
            // the transfer after it names the attempt too
            assert!(
                said.len() > 2 && said.iter().all(|line| line.ends_with("; attempt 2 of 3")),
                "{operation}: {said:?}"
            );
        }
        if operation == "clone" {
            assert_eq!(run_git(&target, &["status", "--porcelain"]), "");
            assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 1);
        }
        if operation.starts_with("push") {
            assert_eq!(std::fs::read_to_string(work.join("hook-ran")).unwrap(), "ran\n", "{operation}: the hook");
            let bare = bare_of(&server);
            assert_eq!(run_git(&bare, &["rev-parse", "main"]), run_git(&work, &["rev-parse", "main"]), "{operation}");
        }
    }
}

/// A `pre-push` and a `reference-transaction` hook see what they see without a limit, once: also when the limit comes with the
/// second connection of a fetch (a new tag of an old commit is not in the first one's pack).
#[test]
fn a_hook_does_not_run_again() {
    gated!();
    let scratch = Scratch::new("http_retries_hooks");
    let server = harness::backend("retries-hooks", &[]);
    for operation in ["fetch", "pull", "push"] {
        let turns: &[&[Turn]] = &[&[], &[limited("0"), limited("0")], &[passed(), limited("0")]];
        let mut ran = Vec::new();
        for (index, plan) in turns.iter().enumerate() {
            let source = scratch.work(&format!("source-{operation}-{index}"));
            publish(&server, &source);
            let bare = bare_of(&server);
            let work = scratch.path(&format!("work-{operation}-{index}"));
            run_git(&scratch.dir, &["clone", "--quiet", bare.to_str().unwrap(), work.to_str().unwrap()]);
            harness::commit(if operation == "push" { &work } else { &source }, "b.txt", "b\n", "two");
            if operation != "push" {
                run_git(&source, &["tag", "-a", "-m", "old", "old", "HEAD~1"]);
                run_git(&source, &["push", "--quiet", bare.to_str().unwrap(), "main", "old"]);
            }
            let front = Front::new(server.port, GET, plan.to_vec());
            run_git(&work, &["remote", "set-url", "origin", &front.address()]);
            run_git(&work, &["config", "http.maxRetries", "3"]);
            let log = work.join(".git").join("ran");
            let line =
                |name: &str| format!("#!/bin/sh\n{{ echo {name} $1; sed 's/[0-9a-f]\\{{40\\}}/id/g'; }} >> .git/ran\n");
            for name in ["pre-push", "reference-transaction"] {
                harness::write_hook(&work.join(".git"), name, &line(name).replace(&front.port.to_string(), "port"));
            }
            let git = engine_with_a_shell();
            let location = git.open(&work).unwrap();
            let done = match operation {
                "fetch" => git.fetch(&location, &Cancel::new(), None),
                "pull" => git.pull(&location, None),
                _ => git.push(&location, "main", None, None),
            };
            done.unwrap_or_else(|error| panic!("{operation}, {index}: {error:#}"));
            let limits = front.answers(GET).iter().filter(|answer| *answer == "429").count();
            // (a push has one connection, so its third plan limits nothing)
            assert_eq!(
                limits,
                if operation == "push" { [0, 2, 0][index] } else { [0, 2, 1][index] },
                "{operation}, {index}"
            );
            let text = std::fs::read_to_string(&log).unwrap().replace(&front.port.to_string(), "port");
            ran.push(text);
        }
        assert!(ran[0].contains(if operation == "push" { "pre-push" } else { "reference-transaction" }), "{}", ran[0]);
        assert_eq!(ran[0].matches("pre-push").count(), usize::from(operation == "push"), "{}", ran[0]);
        assert_eq!((&ran[1], &ran[2]), (&ran[0], &ran[0]), "{operation}");
    }
}

/// A 429 to what follows the first question ends the operation, for Git and for the engine, and shows nothing of ours.
#[test]
fn nothing_after_the_first_question_is_sent_again() {
    gated!();
    let scratch = Scratch::new("http_retries_post");
    let server = harness::backend("retries-post", &[]);
    let source = source_of(&scratch);
    let post = "POST";
    for operation in ["fetch", "push"] {
        for side in ["git", "ours"] {
            publish(&server, &source);
            let front = Front::new(server.port, post, vec![limited("0"), limited("0"), limited("0")]);
            let settings = "[http]\nmaxRetries = 3\n[protocol]\nversion = 0\n";
            let work = repository(&scratch, &format!("{side}-{operation}"), &front.address(), settings);
            let before = run_git(&bare_of(&server), &["rev-parse", "main"]);
            if operation == "push" {
                run_git(&work, &["reset", "--quiet", "--hard", &fetched(&work, &server)]);
                harness::commit(&work, "b.txt", "b\n", "two");
            }
            let said = if side == "git" {
                let arguments: &[&str] = if operation == "push" { &["push", "origin", "main"] } else { &["fetch"] };
                let (done, said) = harness::try_git(&work, arguments);
                assert!(!done, "{operation}");
                said
            } else {
                let git = engine(&[]);
                let location = git.open(&work).unwrap();
                let failed = if operation == "push" {
                    git.push(&location, "main", Some("origin"), None)
                } else {
                    git.fetch(&location, &Cancel::new(), None)
                };
                format!("{:#}", failed.unwrap_err())
            };
            assert_eq!(front.answers(post), ["429"], "{side}, {operation}: {said}");
            assert!(said.contains("429") && !said.contains("first question"), "{side}, {operation}: {said}");
            assert_eq!(run_git(&bare_of(&server), &["rev-parse", "main"]), before, "{side}, {operation}");
        }
    }
}

/// The server's `main`, fetched past the front.
fn fetched(work: &Path, server: &harness::Server) -> String {
    run_git(work, &["fetch", "--quiet", bare_of(server).to_str().unwrap(), "main"]);
    run_git(work, &["rev-parse", "FETCH_HEAD"])
}

/// Cancel ends a long wait at once, and a clone has left nothing.
#[test]
fn cancel_ends_the_wait_at_once() {
    gated!();
    let scratch = Scratch::new("http_retries_cancel");
    let server = harness::backend("retries-cancel", &[]);
    publish(&server, &source_of(&scratch));
    let settings = "[http]\nmaxRetries = 3\n";
    for operation in ["fetch", "clone"] {
        let front = Front::new(server.port, GET, vec![limited("200")]);
        let (git, cancel) = (engine(&[]), Cancel::new());
        let from = RefCell::new(None);
        let report = |progress: Progress| {
            if progress.phase.contains("asks to wait 200 s") {
                *from.borrow_mut() = Some(Instant::now());
                let cancel = cancel.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(200));
                    cancel.cancel();
                });
            }
        };
        let parent = scratch.path("clones");
        let ended = if operation == "clone" {
            std::fs::create_dir(&parent).unwrap();
            with_the_persons(settings, || {
                git.clone_repository_with_progress(&front.address(), &parent.join("c"), Some(&report), &cancel, None)
                    .map(|_| ())
            })
        } else {
            let work = repository(&scratch, "work", &front.address(), settings);
            git.fetch_with_progress(&git.open(&work).unwrap(), Some(&report), &cancel, None)
        };
        assert!(is_cancelled(&ended.unwrap_err()), "{operation}");
        assert!(from.borrow().expect("a wait").elapsed() < Duration::from_secs(20), "{operation}");
        assert_eq!(front.answers(GET), ["429"], "{operation}");
        if operation == "clone" {
            assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 0);
        }
    }
}

/// The sign-in that was given is used for the repeated question too; nobody is asked a second time.
#[test]
fn a_sign_in_is_not_asked_for_again() {
    gated!();
    let scratch = Scratch::new("http_retries_sign_in");
    let server = harness::backend("retries-sign-in", &[]);
    publish(&server, &source_of(&scratch));
    let asks = || ("401 Unauthorized", "WWW-Authenticate: Basic realm=\"x\"\r\n".to_string());
    // the question of a try is asked without the sign-in first
    let plan = vec![limited("0"), asks(), limited("0"), asks()];
    let front = Front::new(server.port, GET, plan);
    let work = repository(&scratch, "work", &front.address(), "[http]\nmaxRetries = 3\n");
    let git = engine(&[]);
    git.set_session_credential(&front.address(), USER, PASSWORD);
    git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap();
    let asked: Vec<(String, bool)> =
        front.requests(GET).into_iter().map(|request| (request.answer, request.signed_in)).collect();
    let expected = [("429", false), ("401", false), ("429", true), ("401", false), ("passed", true)];
    assert_eq!(asked, expected.map(|(answer, signed_in)| (answer.to_string(), signed_in)));
}

/// A store that keeps what it is given, and every write to it.
#[derive(Debug, Default)]
struct Store(Mutex<Vec<(String, StoredCredential)>>);

impl CredentialStore for Store {
    fn find(&self, service: &str) -> Result<Option<StoredCredential>, String> {
        Ok(self.0.lock().unwrap().iter().find(|(known, _)| known == service).map(|(_, credential)| credential.clone()))
    }

    fn names(&self, prefix: &str) -> Result<Vec<(String, String)>, String> {
        let entries = self.0.lock().unwrap();
        let fitting = entries.iter().filter(|(known, _)| known.starts_with(prefix));
        Ok(fitting.map(|(known, c)| (known.clone(), c.username.clone())).collect())
    }

    fn read(&self, service: &str, username: &str) -> Result<Option<StoredCredential>, String> {
        let entries = self.0.lock().unwrap();
        Ok(entries.iter().find(|(known, c)| known == service && c.username == username).map(|(_, c)| c.clone()))
    }

    fn save(&self, service: &str, credential: &StoredCredential) -> Result<(), String> {
        self.0.lock().unwrap().push((service.to_string(), credential.clone()));
        Ok(())
    }

    fn writable(&self) -> bool {
        true
    }

    fn available(&self) -> bool {
        true
    }
}

/// Nothing is stored and the person types the password: one question for the whole operation, however often the server turns the
/// request with the sign-in away after it. The answer is offered to the store after it worked, and not before.
#[test]
fn a_typed_password_is_asked_for_once() {
    gated!();
    let scratch = Scratch::new("http_retries_typed");
    let server = harness::backend("retries-typed", &[]);
    publish(&server, &source_of(&scratch));
    let asks = || ("401 Unauthorized", "WWW-Authenticate: Basic realm=\"x\"\r\n".to_string());
    let limits = || limited("0");
    // the server's answers, how often the person is asked, whether it ends well, what became of the wish to save the sign-in
    let cases = [
        ("one limit", vec![asks(), asks(), limits(), asks(), passed()], 1, true),
        ("two limits", vec![asks(), asks(), limits(), asks(), limits(), asks(), passed()], 1, true),
        ("a limit before the question too", vec![limits(), asks(), asks(), limits(), asks(), passed()], 1, true),
        ("limits to the end", vec![asks(), asks(), limits(), asks(), limits(), asks(), limits()], 1, false),
        // the password was wrong: that is another question, and the old password is not sent again
        ("a refusal after a limit", vec![asks(), asks(), limits(), asks(), asks(), asks(), passed()], 2, true),
    ];
    for (index, (name, plan, questions, ends_well)) in cases.into_iter().enumerate() {
        let count = plan.len();
        let front = Front::new(server.port, GET, plan);
        let work = repository(&scratch, &format!("work-{index}"), &front.address(), "[http]\nmaxRetries = 3\n");
        let git = engine(&[]);
        let store = Arc::new(Store::default());
        git.set_credential_store(store.clone());
        let location = git.open(&work).unwrap();
        // what the app does: run, ask, give the answer for this session, run again
        let mut asked = 0;
        let ended = loop {
            let ended = git.fetch(&location, &Cancel::new(), None);
            assert!(store.0.lock().unwrap().is_empty(), "{name}: saved without a word");
            let Some(question) = ended.as_ref().err().and_then(needs_sign_in) else { break ended };
            asked += 1;
            assert!(asked <= questions, "{name}: asked again");
            let expected = if asked == 1 { SignInReason::NothingStored } else { SignInReason::Rejected };
            assert_eq!(question.reason, expected, "{name}");
            git.set_session_credential(&question.url, USER, &format!("{PASSWORD}-{asked}"));
        };
        assert_eq!((asked, ended.is_ok()), (questions, ends_well), "{name}: {ended:?}");
        assert_eq!(front.requests(GET).len(), count, "{name}: {:?}", front.answers(GET));
        let outcome = git.save_session_sign_in(&front.address(), USER, ended.is_ok()).unwrap();
        assert_eq!(outcome, if ends_well { SaveOutcome::Saved } else { SaveOutcome::NotAccepted }, "{name}");
        let saved: Vec<String> = store.0.lock().unwrap().iter().map(|(_, saved)| saved.secret.clone()).collect();
        let last = format!("{PASSWORD}-{questions}");
        assert_eq!(saved, if ends_well { vec![last] } else { vec![] }, "{name}");
    }
}

/// What a server writes into the header is neither shown nor taken for the mark that the answer was one to the first question.
#[test]
fn the_text_of_the_header_is_not_shown() {
    gated!();
    let scratch = Scratch::new("http_retries_text");
    let server = harness::backend("retries-text", &[]);
    publish(&server, &source_of(&scratch));
    let marked = "[first question; Retry-After: 0]";
    let texts = [
        marked.to_string(),
        format!("call us {marked}"),
        "call us ".repeat(40),
        "call\tus".into(),
        "call us %s%n".into(),
    ];
    for (index, text) in texts.iter().enumerate() {
        for settings in ["", "[http]\nmaxRetries = 2\nretryAfter = -1\n"] {
            for method in [GET, "POST"] {
                let front = Front::new(server.port, method, vec![limited(text), limited(text)]);
                let name = format!("work-{index}-{}-{method}", settings.len());
                let work = repository(&scratch, &name, &front.address(), settings);
                let git = engine(&[]);
                let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
                let said = format!("{error:#} {error:?}");
                // (with RUST_BACKTRACE the names of functions follow)
                let said = said.split("Stack backtrace:").next().unwrap();
                assert!(said.contains("429"), "{said}");
                assert!(!said.contains("call") && !said.contains("first question") && !said.contains('['), "{said}");
                assert_eq!(front.answers(method), ["429"], "{text:?}, {method}");
            }
        }
    }
}

/// A proxy that turns away the connection to an https server is not asked again, by Git or by the engine; one that answers a
/// plain http question itself is, as a server.
#[test]
fn a_proxys_429_counts_only_where_it_answers_the_question() {
    gated!();
    let scratch = Scratch::new("http_retries_proxy");
    for (method, scheme, times) in [("CONNECT", "https", 1), (GET, "http", 3)] {
        for side in ["git", "ours"] {
            let proxy = Front::new(1, method, vec![limited("0"); 5]);
            let settings = format!("[http]\nmaxRetries = 3\nproxy = http://127.0.0.1:{}\n", proxy.port);
            let address = format!("{scheme}://sgd-no-such-host.invalid/r.git");
            let work = repository(&scratch, &format!("{side}-{scheme}"), &address, &settings);
            let said = if side == "git" {
                let (done, said) = harness::try_git(&work, &["fetch"]);
                assert!(!done);
                said
            } else {
                let git = engine(&[]);
                format!("{:#}", git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err())
            };
            assert_eq!(proxy.answers(method).len(), times, "{side}, {scheme}: {said}");
            assert!(!said.contains("first question"), "{said}");
        }
    }
}
