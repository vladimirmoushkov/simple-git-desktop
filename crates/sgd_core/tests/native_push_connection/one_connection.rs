//! Servers that take one connection at a time: another one is closed at once, never answered, or waits until the one before it has
//! ended. A transfer needs one connection, so it goes there as with any other server, and when it has ended its connection has, too.

use super::at_its_end::{WHAT, run, something_to_fetch, went_well};
use super::sign_in::Size;
use super::*;
use std::time::{Duration, Instant};

/// Far below the time that is given to a connection that gets no answer (60 s).
const AT_MOST: Duration = Duration::from_secs(20);

/// The ports of the connections that came to the server (`came`), or ended there (`ended`).
fn ports(place: &Place, what: &str) -> Vec<String> {
    let text = std::fs::read_to_string(format!("{}.{what}", place.server.log.display())).unwrap_or_default();
    let mut ports: Vec<String> = text.lines().map(String::from).collect();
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

#[test]
fn a_server_that_takes_one_connection_at_a_time_is_enough() {
    gated!();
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
        let begun = Instant::now();
        went_well(&place, what, run(&place, what), &row);
        let (came, taken) = (ports(&place, "came").len(), begun.elapsed());
        println!("EVIDENCE|one connection at a time|{row}|{came} came, {} ms", taken.as_millis());
        assert!(taken < AT_MOST, "{row}: {taken:?}");
        none_is_open(&place, &row);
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
