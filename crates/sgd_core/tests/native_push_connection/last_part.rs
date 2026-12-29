//! A push that ends close to its end. The server has it only when the last byte of the pack's checksum is there, and what comes
//! then is lost with the connection. So a push that ends without an answer has either changed the remote, and it is said that it
//! may have, or it has not. A remote that changed after a push that "was cancelled" or that failed as any request does is the one
//! thing that must never be seen here.
//!
//! The server gives Git what it has read, as one does that passes on what comes in.

use super::*;
use sgd_core::{Progress, is_cancelled};
use std::cell::Cell;
use std::time::{Duration, Instant};

const TAKES: [&str; 2] = ["--take-of-push", "take"];

/// How the push goes: as one request, or in pieces (`http.postBuffer = 1`), as one does that is larger than a megabyte.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    Whole,
    Pieces,
}

fn ways() -> Vec<(bool, Way)> {
    [false, true].iter().flat_map(|secure| [Way::Whole, Way::Pieces].map(|way| (*secure, way))).collect()
}

/// A place with a server that reads as much of a push as it is told. The pack of a push in pieces is several writes long.
fn place(name: &str, secure: bool, way: Way) -> Place {
    if way == Way::Whole {
        return Place::new(name, secure, &TAKES);
    }
    let small = Place::made();
    let made = made_once("place-of-pieces", |folder| {
        copy_all(&small, folder);
        let work = folder.join("work");
        super::sign_in::commit_large(&work, 150_000);
        run_git(&work, &["config", "http.postBuffer", "1"]);
    });
    Place::from(&made, name, secure, &TAKES)
}

/// What became of a push: whether the remote has it, how many bytes came there, and what was said.
#[derive(Debug)]
struct Ended {
    changed: bool,
    came: usize,
    said: Result<(), anyhow::Error>,
}

impl Ended {
    fn is_unsure(&self) -> bool {
        self.said.as_ref().is_err_and(|error| push_unsure(error).is_some())
    }

    #[track_caller]
    fn is_true(&self, what: &str) {
        match &self.said {
            Ok(()) => assert!(self.changed, "{what}: said to have arrived: {self:?}"),
            Err(_) => assert!(!self.changed || self.is_unsure(), "{what}: the remote was changed: {self:?}"),
        }
    }
}

impl Place {
    /// What the server wrote down of the pushes: `reads` when one began, and then how much of it came.
    fn taken(&self) -> Vec<String> {
        let text = std::fs::read_to_string(format!("{}.taken", self.server.log.display())).unwrap_or_default();
        text.lines().map(str::to_string).collect()
    }

    /// Pushes to a server that closes the connection after `bytes` of the push, and puts the remote back.
    fn push_of(&self, bytes: usize, cancel: &Cancel, progress: Option<&dyn Fn(Progress)>) -> Ended {
        std::fs::write(self.server.root.join("take"), bytes.to_string()).unwrap();
        let (seen, before) = (self.taken().len(), run_git(&self.bare, &["rev-parse", "main"]));
        let location = self.git.open(&self.work).unwrap();
        let said = self.git.push_with_progress(&location, "main", Some("origin"), progress, cancel, None);
        // (the server may still be reading what a cancelled push left on the way)
        let began = Instant::now();
        std::thread::sleep(Duration::from_millis(if cancel.is_cancelled() { 300 } else { 0 }));
        while self.taken().last().is_some_and(|line| line == "reads") {
            assert!(began.elapsed() < Duration::from_secs(60), "the server does not end");
            std::thread::sleep(Duration::from_millis(5));
        }
        let changed = run_git(&self.bare, &["rev-parse", "main"]) != before;
        if changed {
            run_git(&self.bare, &["update-ref", "refs/heads/main", before.trim()]);
            run_git(&self.work, &["update-ref", "-d", "refs/remotes/origin/main"]);
        }
        let came = self.taken()[seen..].iter().filter_map(|line| line.parse().ok()).max().unwrap_or(0);
        Ended { changed, came, said }
    }

    /// The server reads the push to its end, and closes the connection where the answer would be. How long the push is.
    fn push_of_all(&self, what: &str) -> usize {
        let all = self.push_of(usize::MAX >> 1, &Cancel::new(), None);
        all.is_true(what);
        assert!(all.changed, "{what}: {all:?}");
        all.came
    }
}

/// The server closes the connection after so many bytes: all of them and the end of the request, all of them, and each number
/// down to 40 less, which is before the checksum of a pack with names of either length.
#[test]
fn a_push_that_ends_at_its_last_bytes_is_not_told_as_one_that_did_not_arrive() {
    gated!();
    side_by_side(&ways(), |&(secure, way)| {
        let what = format!("{way:?}, https {secure}");
        let place = place("last-bytes", secure, way);
        let all = place.push_of_all(&what);
        let mut unsure = 0;
        for less in (0..=40).chain([all / 2, all]) {
            let what = format!("{what}, {less} less than {all}");
            let ended = place.push_of(all - less, &Cancel::new(), None);
            ended.is_true(&what);
            assert_eq!((ended.came, ended.changed), (all - less, less == 0), "{what}: {ended:?}");
            unsure += usize::from(ended.is_unsure());
        }
        println!("EVIDENCE|push at its last bytes|{what}|{all} bytes, {unsure} of 43 may have arrived");
    });
}

/// A cancel at each number the person sees, and the last comes when the end of the pack was given to the connection. With WinHTTP
/// that end stays here until the push is finished, so all these are cancelled in time. (Elsewhere it is out by then when the push
/// goes in pieces, and it is said that it may have arrived, from the first byte on.)
#[test]
fn a_push_cancelled_at_any_number_has_not_arrived_or_may_have() {
    gated!();
    side_by_side(&ways(), |&(secure, way)| {
        let place = place("last-number", secure, way);
        let all = place.push_of_all(&format!("{way:?}, https {secure}"));
        let count = |stop: Option<usize>| {
            let (cancel, numbers) = (Cancel::new(), Cell::new(0));
            let progress = |report: Progress| {
                if report.phase == "Writing objects" && report.completed.is_some() {
                    if Some(numbers.replace(numbers.get() + 1)) == stop {
                        cancel.cancel();
                    }
                    // (a number comes only when time has passed since the one before)
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            (place.push_of(all, &cancel, Some(&progress)), numbers.get())
        };
        let numbers = count(None).1;
        // (there is no answer, so the last one is that of the last write)
        assert!(numbers >= if way == Way::Pieces { 4 } else { 2 }, "{way:?}: {numbers} numbers");
        for stop in 0..numbers {
            let what = format!("{way:?}, https {secure}, cancelled at number {stop} of {numbers}");
            let (ended, _) = count(Some(stop));
            ended.is_true(&what);
            let error = ended.said.as_ref().expect_err(&what);
            let careful = way == Way::Pieces && !cfg!(windows);
            assert_eq!((ended.is_unsure(), is_cancelled(error)), (careful, !careful), "{what}: {ended:?}");
            assert_eq!(ended.changed, careful && stop == numbers - 1, "{what}: {ended:?}");
        }
    });
}

/// The checksum of a pack is 32 bytes long there.
#[test]
fn with_sha256_names() {
    gated!();
    harness::these_with_sha256_names(&["last_part::"], &[]);
}

/// Probe, not for joining: what a push of about 100 MB takes, and in how many pieces it comes. `SGD_WHICH` names the build.
#[test]
#[ignore = "a measurement"]
fn a_push_of_100_mb() {
    gated!();
    let which = std::env::var("SGD_WHICH").unwrap_or_default();
    let small = Place::made();
    let made = made_once("place-of-100-mb", |folder| {
        copy_all(&small, folder);
        super::sign_in::commit_large(&folder.join("work"), 100_000_000);
    });
    for round in 0..3 {
        let place = Place::from(&made, "large", false, &[]);
        let began = Instant::now();
        place.push().unwrap();
        let took = began.elapsed();
        assert!(place.arrived());
        let server = std::fs::read_to_string(format!("{}.uploads", place.server.log.display())).unwrap();
        println!("MEASURE | {which} | round {round} | {:.3} s | {}", took.as_secs_f64(), server.lines().last().unwrap());
    }
}
