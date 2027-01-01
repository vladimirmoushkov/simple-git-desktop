//! Servers that take one connection at a time: another one is closed at once, never answered, or waits until the one before it has
//! ended. A transfer needs one connection, so it goes there as with any other server, and when it has ended its connection has, too.
//! Where Windows keeps that connection (`connections_stay`), the next transfer closes it. And several transfers with one server: no
//! request goes on a connection of another transfer.

use super::at_its_end::{WHAT, run, something_to_fetch, went_well};
use super::sign_in::Size;
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// Far below the time that is given to a connection that gets no answer (60 s).
const AT_MOST: Duration = Duration::from_secs(20);

/// The ports of the connections that came to the server (`came`), or ended there (`ended`), one after the other.
pub(super) fn in_order(place: &Place, what: &str) -> Vec<String> {
    let text = std::fs::read_to_string(format!("{}.{what}", place.server.log.display())).unwrap_or_default();
    text.lines().map(String::from).collect()
}

/// The same, sorted.
fn ports(place: &Place, what: &str) -> Vec<String> {
    let mut ports = in_order(place, what);
    ports.sort();
    ports
}

/// All of them have ended. (The server hears of it a moment later.)
fn none_is_open(place: &Place, row: &str) {
    let begun = Instant::now();
    while ports(place, "came") != ports(place, "ended") {
        let (came, ended) = (ports(place, "came"), ports(place, "ended"));
        assert!(begun.elapsed() < Duration::from_secs(5), "{row}: {came:?}, {ended:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Windows refuses the option for connections that belong to one session of WinHTTP (patch 148 of third_party/libgit2-sys). It is
/// asked for the option, as the engine asks: a version number would be a guess.
#[cfg(windows)]
fn connections_stay() -> bool {
    use std::ffi::c_void;
    #[link(name = "winhttp")]
    unsafe extern "system" {
        fn WinHttpOpen(
            agent: *const u16,
            access: u32,
            proxy: *const u16,
            bypass: *const u16,
            flags: u32,
        ) -> *mut c_void;
        fn WinHttpSetOption(handle: *mut c_void, option: u32, value: *const c_void, size: u32) -> i32;
        fn WinHttpCloseHandle(handle: *mut c_void) -> i32;
    }
    const NO_PROXY: u32 = 1;
    const DISABLE_GLOBAL_POOLING: u32 = 195;
    const INVALID_OPTION: i32 = 12009;
    let yes = 1i32;
    // SAFETY: no text is given; the value lives as long as the call that reads it, and the handle is closed once.
    let refused = unsafe {
        let session = WinHttpOpen(std::ptr::null(), NO_PROXY, std::ptr::null(), std::ptr::null(), 0);
        assert!(!session.is_null(), "{}", std::io::Error::last_os_error());
        let taken = WinHttpSetOption(session, DISABLE_GLOBAL_POOLING, (&raw const yes).cast(), 4) != 0;
        let refused = (!taken).then(std::io::Error::last_os_error);
        WinHttpCloseHandle(session);
        refused
    };
    // (any other answer is no reason to expect less)
    assert!(refused.as_ref().is_none_or(|why| why.raw_os_error() == Some(INVALID_OPTION)), "{refused:?}");
    refused.is_some()
}

#[cfg(not(windows))]
fn connections_stay() -> bool {
    false
}

/// So many transfers without a sign-in have ended where Windows keeps connections: the newest one's is open, and only that one.
fn the_newest_is_open(place: &Place, transfers: usize, row: &str) {
    // (the server would hear of its end a moment later)
    std::thread::sleep(Duration::from_secs(1));
    let (came, ended) = (in_order(place, "came"), in_order(place, "ended"));
    assert!(came.len() == transfers && ended == came[..transfers - 1], "{row}: {came:?}, {ended:?}");
}

/// The transfer, and one more after it.
#[test]
fn a_server_that_takes_one_connection_at_a_time_is_enough() {
    gated!();
    let stay = connections_stay();
    if stay {
        println!("EVIDENCE|one connection at a time|this Windows keeps the connection of a transfer without a sign-in");
    }
    let mut rows = Vec::new();
    for secure in [false, true] {
        for how in ["any", "closed", "mute", "queue"] {
            for what in WHAT {
                rows.extend([(how, what, secure, false), (how, what, secure, true)]);
            }
        }
    }
    side_by_side(&rows, |&(how, what, secure, asks)| {
        let row = format!("{how}, {what}, https {secure}, asks {asks}");
        let mut options = if how == "any" { Vec::new() } else { vec!["--one", how] };
        options.extend(if asks { &["--user", USER, "--password", PASSWORD][..] } else { &[] });
        let place = Place::with_size(&format!("one-{how}-{what}"), secure, &options, Size::Small);
        something_to_fetch(&place);
        if asks {
            place.sign_in(PASSWORD);
        }
        for (nth, what) in [what, "fetch"].into_iter().enumerate() {
            let begun = Instant::now();
            let done = run(&place, what);
            let taken = begun.elapsed();
            if nth == 0 {
                went_well(&place, what, done, &row);
            } else {
                done.0.unwrap_or_else(|error| panic!("{row}, one more: {error:#}"));
            }
            let came = ports(&place, "came").len();
            println!("EVIDENCE|one connection at a time|{row}|{}|{came} came, {} ms", nth + 1, taken.as_millis());
            assert!(taken < AT_MOST, "{row}: {taken:?}");
            // (a connection with a sign-in ends with its transfer there, too)
            if stay && !asks {
                the_newest_is_open(&place, nth + 1, &row);
            } else {
                none_is_open(&place, &row);
            }
        }
    });
}

/// A transfer in a repository of its own, so that a fetch has a list and objects, and a push a commit and a branch.
pub(super) struct Operation<'a> {
    place: &'a Place,
    pub(super) name: String,
    what: &'static str,
    pub(super) work: PathBuf,
}

/// How a transfer ended. An error is one that says nothing of the push: it did not arrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum End {
    Well,
    NotSent,
    Error,
    MayHaveArrived,
}

impl Operation<'_> {
    /// The server reads the name in a header: whose a request is, and how it is asked for a sign-in (`--by-operation`).
    pub(super) fn new<'a>(place: &'a Place, name: &str, what: &'static str) -> Operation<'a> {
        let work = place.work.with_file_name(name);
        copy_all(&place.work, &work);
        run_git(&work, &["config", "http.extraHeader", &format!("X-Operation: {name}")]);
        if name.starts_with("moved") {
            let address = run_git(&work, &["remote", "get-url", "origin"]).replace("/a.git", "/old.git");
            run_git(&work, &["remote", "set-url", "origin", &address]);
        }
        if what == "push" {
            run_git(&work, &["switch", "--quiet", "-c", name]);
            harness::commit(&work, "own.txt", name, name);
        }
        Operation { place, name: name.into(), what, work }
    }

    pub(super) fn is_push(&self) -> bool {
        self.what == "push"
    }

    pub(super) fn run(&self) -> End {
        self.run_and_say().0
    }

    /// How it ended, and the error.
    pub(super) fn run_and_say(&self) -> (End, String) {
        let Operation { place, name, what, work } = self;
        let at = place.git.open(work).unwrap();
        if *what == "fetch" {
            if let Err(error) = place.git.fetch(&at, &Cancel::new(), None) {
                println!("EVIDENCE|a fetch with an error|{name}|{error:#}");
                return (End::Error, format!("{error:#}"));
            }
            run_git(work, &["rev-parse", "--verify", "refs/remotes/origin/more"]);
            return (End::Well, String::new());
        }
        let done = place.git.push_with_progress(&at, name, Some("origin"), None, &Cancel::new(), None);
        let branch = format!("refs/heads/{name}");
        let is_there = harness::try_git(&place.bare, &["rev-parse", "--verify", "--quiet", &branch]).1
            == run_git(work, &["rev-parse", "HEAD"]);
        let Err(error) = done else {
            assert!(is_there, "{name}");
            return (End::Well, String::new());
        };
        let said = format!("{error:#}");
        println!("EVIDENCE|a push with an error|{name}|there: {is_there}|{}", said.replace('\n', " / "));
        if push_unsure(&error).is_some() {
            return (End::MayHaveArrived, said);
        }
        assert!(!is_there, "{name}: {said}");
        let is_not_sent = said.contains("was not sent") || said.contains("was not changed");
        (if is_not_sent { End::NotSent } else { End::Error }, said)
    }
}

/// Each connection has served one transfer. Those with a request, and the transfers, each with the number of its requests.
fn each_has_its_own(place: &Place, row: &str) -> (usize, BTreeMap<String, usize>) {
    let mut whose = BTreeMap::<String, BTreeSet<String>>::new();
    let mut requests = BTreeMap::new();
    for line in in_order(place, "whose") {
        let (port, operation) = line.split_once(' ').unwrap();
        whose.entry(port.into()).or_default().insert(operation.into());
        *requests.entry(operation.trim_start_matches("X-Operation: ").to_string()).or_default() += 1;
    }
    assert!(whose.values().all(|all| all.len() == 1), "{row}: {whose:?}");
    (whose.len(), requests)
}

/// Fetches from one server, one after the other and six at once: a connection serves one of them only, whether it is new or was
/// kept.
#[test]
fn each_operation_has_connections_of_its_own() {
    gated!();
    side_by_side(&[false, true], |&secure| {
        let place = Place::with_size("own-connections", secure, &[], Size::Small);
        something_to_fetch(&place);
        let fetch = |name: String| assert_eq!(Operation::new(&place, &name, "fetch").run(), End::Well);
        for round in 0..3 {
            (0..3).for_each(|nth| fetch(format!("alone-{round}-{nth}")));
            std::thread::scope(|scope| {
                for nth in 0..6 {
                    scope.spawn(move || fetch(format!("at-once-{round}-{nth}")));
                }
            });
        }
        let (connections, requests) = each_has_its_own(&place, &format!("https {secure}"));
        println!("EVIDENCE|own connections|https {secure}|{connections} for {} operations", requests.len());
        assert!(requests.len() == 27 && requests.values().all(|&count| count == 2), "{requests:?}");
    });
}

/// How a transfer is asked for a sign-in, or that it is sent on to another address. (`digest` and `ntlm`: WinHTTP only.)
fn kinds() -> &'static [&'static str] {
    if cfg!(windows) { &["basic", "moved", "digest", "ntlm"] } else { &["basic", "moved"] }
}

pub(super) const BY_OPERATION: [&str; 9] = [
    "--by-operation",
    "--user",
    USER,
    "--password",
    PASSWORD,
    "--redirect-from",
    "/old.git",
    "--redirect-to",
    "/a.git",
];

/// Six at once, fetches and pushes, with a sign-in or a redirect: a transfer has more requests then, and between them others leave
/// their connections.
#[test]
fn a_transfer_with_more_requests_has_connections_of_its_own() {
    gated!();
    side_by_side(&[false, true], |&secure| {
        let row = format!("https {secure}");
        let place = Place::with_size("own-signed", secure, &BY_OPERATION, Size::Small);
        something_to_fetch(&place);
        place.sign_in(PASSWORD);
        let all: Vec<_> = kinds().iter().flat_map(|kind| ["fetch", "push"].map(|what| (*kind, what))).collect();
        let ends = std::sync::Mutex::new(BTreeMap::<_, usize>::new());
        for round in 0..4 {
            let at_once: Vec<_> = (0..6)
                .map(|nth| {
                    let (kind, what) = all[(6 * round + nth) % all.len()];
                    let other = Operation::new(&place, &format!("free-{round}-{nth}"), "fetch");
                    (other, kind, Operation::new(&place, &format!("{kind}-{what}-{round}-{nth}"), what))
                })
                .collect();
            let begin = std::sync::Barrier::new(at_once.len());
            std::thread::scope(|scope| {
                for (other, kind, operation) in &at_once {
                    let (begin, ends) = (&begin, &ends);
                    scope.spawn(move || {
                        begin.wait();
                        assert_eq!(other.run(), End::Well);
                        let end = operation.run();
                        *ends.lock().unwrap().entry((*kind, operation.what, end)).or_default() += 1;
                    });
                }
            });
        }
        let (connections, requests) = each_has_its_own(&place, &row);
        let ends = ends.into_inner().unwrap();
        println!(
            "EVIDENCE|own connections, more requests|{row}|{connections} for {} operations|{ends:?}",
            requests.len()
        );
        assert_eq!((requests.len(), ends.values().sum::<usize>()), (48, 24), "{row}: {requests:?}");
        // (no connection ended without a word)
        assert!(ends.keys().all(|(.., end)| matches!(end, End::Well | End::NotSent)), "{row}: {ends:?}");
    });
}

/// The requests for a list that a transfer has made after the first one with objects.
fn lists_after_the_first_post(place: &Place, name: &str) -> usize {
    let whose = in_order(place, "whose");
    let is_its = |port: &str| whose.contains(&format!("{port} X-Operation: {name}"));
    let served = in_order(place, "served");
    let its = served.iter().map(|line| line.split_once(' ').unwrap()).filter(|(port, _)| is_its(port));
    its.skip_while(|(_, method)| *method == "GET").filter(|(_, method)| *method == "GET").count()
}

/// What the server does with the request it held, when the others have left their connections.
const ANSWERS: &str = "answers";
const ENDS: &str = "end";

/// The moment is made here, and not left to chance: a request waits at the server until three others have left their connections.
/// Then it is answered, or its connection ends, and the next request of its transfer finds theirs.
#[test]
fn the_next_request_goes_past_the_connections_of_others() {
    gated!();
    let stay = connections_stay();
    let mut moments = vec![
        ("basic", "question:1", ANSWERS),
        ("moved", "GET:1", ANSWERS),
        ("basic", "GET:2", ENDS),
        ("basic", "POST:1", ENDS),
    ];
    if cfg!(windows) {
        // (with `digest` the connection ends with the question, so what follows needs another one, which is looked at, too. WinHTTP
        // asks for a push again there and never sends it by itself: no push ended because of this look)
        moments.extend([
            ("digest", "question:2", ANSWERS),
            ("digest", "question:3", ANSWERS),
            ("ntlm", "question:2", ANSWERS),
        ]);
    }
    let mut rows = Vec::new();
    for secure in [false, true] {
        for moment in &moments {
            rows.extend(
                [("fetch", Size::Small), ("push", Size::Small)].map(|(what, size)| (*moment, what, size, secure)),
            );
            if matches!(moment.1, "POST:1" | "question:3") {
                rows.push((*moment, "push", Size::Large, secure));
            }
        }
        // "not yet" is no answer: the server has all of the push, and passes it on or not. (A large push is the second POST.)
        for how in ["not-yet 100 Continue", "not-yet 103 Early Hints", "taken 100 Continue", "taken 103 Early Hints"] {
            rows.extend(
                [("POST:1", Size::Small), ("POST:2", Size::Large)]
                    .map(|(moment, size)| (("basic", moment, how), "push", size, secure)),
            );
        }
        rows.push((("basic", "POST:1", "not-yet 100 Continue"), "push", Size::Large, secure));
    }
    let not_tried = std::sync::Mutex::new(Vec::new());
    side_by_side(&rows, |&((kind, moment, then), what, size, secure)| {
        let row = format!("{kind}, {moment}, {then}, {what} {size:?}, https {secure}");
        let mut options = BY_OPERATION.to_vec();
        options.extend(["--hold-at", moment]);
        options.extend((then != ANSWERS).then_some(["--then", then]).into_iter().flatten());
        let place = Place::with_size(&format!("own-next-{}", moment.replace(':', "-")), secure, &options, size);
        something_to_fetch(&place);
        place.sign_in(PASSWORD);
        let one = Operation::new(&place, &format!("{kind}-held"), what);
        let others: Vec<_> = (0..3).map(|nth| Operation::new(&place, &format!("free-{nth}"), "fetch")).collect();
        let is_open = || in_order(&place, "came").len() - in_order(&place, "ended").len();
        let (end, was_held, open) = std::thread::scope(|scope| {
            let held = scope.spawn(|| one.run());
            let begun = Instant::now();
            while in_order(&place, "held").is_empty() && !held.is_finished() && begun.elapsed() < AT_MOST {
                std::thread::sleep(Duration::from_millis(5));
            }
            let was_held = !in_order(&place, "held").is_empty();
            std::thread::scope(|scope| {
                for other in &others {
                    scope.spawn(|| assert_eq!(other.run(), End::Well));
                }
            });
            // (the server hears of an end a moment later)
            std::thread::sleep(Duration::from_millis(300));
            let open = is_open();
            std::fs::write(place.server.root.join("go"), "").unwrap();
            (held.join().unwrap_or_else(|why| std::panic::resume_unwind(why)), was_held, open)
        });
        let (connections, requests) = each_has_its_own(&place, &row);
        let (requests, lists) = (requests[&one.name], lists_after_the_first_post(&place, &one.name));
        println!(
            "EVIDENCE|the next request|{row}|held {was_held}, {open} open then, {} now|{end:?}, {requests} requests, {lists} lists \
             after the first POST, {connections} connections",
            is_open(),
        );
        assert!(was_held, "{row}: nothing was waited for");
        // (where Windows keeps connections, the held one and at least one of another transfer)
        if stay && open < 2 {
            not_tried.lock().unwrap().push(row.clone());
        }
        // A fetch comes through. A push is in doubt only where the request with all of it got no answer. (The first POST of a large one
        // has nothing of it.)
        let is_all = what == "push" && moment == if size == Size::Large { "POST:2" } else { "POST:1" };
        assert!(end == End::Well || what == "push", "{row}: {end:?}");
        assert!(end != End::MayHaveArrived || (is_all && then != ANSWERS), "{row}: {end:?}");
        assert!(end != End::Error || then != ANSWERS, "{row}: {end:?}");
        // What the server has read to its end has not arrived only if the server's list says so.
        let was_read = is_all && then != ANSWERS && then != ENDS;
        assert!(!was_read || lists > 0 || end == End::MayHaveArrived, "{row}: {end:?}");
    });
    let not_tried = not_tried.into_inner().unwrap();
    assert!(not_tried.is_empty(), "no connection of another transfer was there:\n{}", not_tried.join("\n"));
}

/// A certificate that isn't accepted any more is asked about again, and nothing is sent until then.
#[test]
fn a_certificate_that_is_not_accepted_any_more_is_asked_about_again() {
    gated!();
    let place = Place::with_size("asked-again", true, &[], Size::Small);
    something_to_fetch(&place);
    let fetch = || place.git.fetch(&place.git.open(&place.work).unwrap(), &Cancel::new(), None).map(|_| ());
    fetch().unwrap();
    let served = place.served();
    place.git.forget_trusted_certificate("127.0.0.1", place.server.port);
    let error = fetch().unwrap_err();
    assert!(sgd_core::untrusted_certificate(&error).is_some(), "{error:#}");
    assert_eq!(place.served(), served);
    let cert = init().root.join("tls").join("cert.pem");
    place.git.trust_certificate("127.0.0.1", place.server.port, &harness::der_of(&cert));
    fetch().unwrap();
    assert!(place.served().len() > served.len());
}

/// A large push has a small request before it.
#[test]
fn a_large_push_goes_to_a_server_that_takes_one_connection_at_a_time() {
    gated!();
    let mut rows = Vec::new();
    for secure in [false, true] {
        rows.extend(["closed", "mute", "queue"].map(|how| (how, secure)));
    }
    side_by_side(&rows, |&(how, secure)| {
        let row = format!("{how}, https {secure}");
        let options = ["--one", how, "--user", USER, "--password", PASSWORD];
        let place = Place::with_size(&format!("one-large-{how}"), secure, &options, Size::Large);
        place.sign_in(PASSWORD);
        let begun = Instant::now();
        place.push().unwrap_or_else(|error| panic!("{row}: {error:#}"));
        let taken = begun.elapsed();
        println!("EVIDENCE|one connection at a time|a large push, {row}|{} came", ports(&place, "came").len());
        assert!(place.arrived() && taken < AT_MOST, "{row}: {taken:?}");
    });
}
