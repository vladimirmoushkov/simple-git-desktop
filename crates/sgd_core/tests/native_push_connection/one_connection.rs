//! Servers that take one connection at a time: another one is closed at once, never answered, or waits until the one before it has
//! ended. A transfer needs one connection, so it goes there as with any other server, and when it has ended its connection has, too.
//! Where Windows keeps that connection (`connections_stay`), the next transfer closes it.

use super::at_its_end::{WHAT, run, something_to_fetch, went_well};
use super::sign_in::Size;
use super::*;
use std::time::{Duration, Instant};

/// Far below the time that is given to a connection that gets no answer (60 s).
const AT_MOST: Duration = Duration::from_secs(20);

/// The ports of the connections that came to the server (`came`), or ended there (`ended`), one after the other.
fn in_order(place: &Place, what: &str) -> Vec<String> {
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

/// Fetches from one server, one after the other and six at once: a connection serves one of them only, whether it is new or was
/// kept. (A header says whose a request is.)
#[test]
fn each_operation_has_connections_of_its_own() {
    gated!();
    side_by_side(&[false, true], |&secure| {
        let place = Place::with_size("own-connections", secure, &[], Size::Small);
        something_to_fetch(&place);
        // (each in a repository of its own, so that it has two requests: the list and the objects)
        let fetch = |name: String| {
            let work = place.work.with_file_name(&name);
            copy_all(&place.work, &work);
            run_git(&work, &["config", "http.extraHeader", &format!("X-Operation: {name}")]);
            let done = place.git.open(&work).and_then(|at| place.git.fetch(&at, &Cancel::new(), None));
            done.unwrap_or_else(|error| panic!("{name}, https {secure}: {error:#}"));
        };
        for round in 0..3 {
            (0..3).for_each(|nth| fetch(format!("alone-{round}-{nth}")));
            std::thread::scope(|scope| {
                for nth in 0..6 {
                    scope.spawn(move || fetch(format!("at-once-{round}-{nth}")));
                }
            });
        }
        let text = std::fs::read_to_string(format!("{}.whose", place.server.log.display())).unwrap();
        let mut whose = std::collections::BTreeMap::<&str, std::collections::BTreeSet<&str>>::new();
        for (port, operation) in text.lines().map(|line| line.split_once(' ').unwrap()) {
            whose.entry(port).or_default().insert(operation);
        }
        assert_eq!(text.lines().count(), 54, "{text}");
        let operations: std::collections::BTreeSet<_> = whose.values().flatten().collect();
        println!("EVIDENCE|own connections|https {secure}|{} for {} operations", whose.len(), operations.len());
        assert_eq!(operations.len(), 27, "{text}");
        assert!(whose.values().all(|all| all.len() == 1), "https {secure}: {whose:?}");
    });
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

/// (Probe only.) How long the connection of a transfer that has ended stays open.
#[test]
#[ignore = "takes minutes"]
fn how_long_a_connection_stays() {
    gated!();
    let mut rows = Vec::new();
    for secure in [false, true] {
        rows.extend([(secure, false), (secure, true)]);
    }
    side_by_side(&rows, |&(secure, asks)| {
        let options = if asks { &["--user", USER, "--password", PASSWORD][..] } else { &[] };
        let place = Place::with_size("how-long", secure, options, Size::Small);
        something_to_fetch(&place);
        if asks {
            place.sign_in(PASSWORD);
        }
        for round in 0..2 {
            run(&place, "fetch").0.unwrap();
            let begun = Instant::now();
            while ports(&place, "came") != ports(&place, "ended") && begun.elapsed() < Duration::from_secs(420) {
                std::thread::sleep(Duration::from_millis(50));
            }
            let (came, ended) = (ports(&place, "came").len(), ports(&place, "ended").len());
            println!(
                "EVIDENCE|how long|https {secure}, asks {asks}|round {round}|{came} came, {ended} ended|{} ms",
                begun.elapsed().as_millis()
            );
        }
    });
}
