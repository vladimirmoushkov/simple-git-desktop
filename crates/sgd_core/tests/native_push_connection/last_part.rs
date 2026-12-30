//! A push that ends close to its end. The server has it only when the last byte of the pack's checksum is there, and what comes
//! then is lost with the connection. So a push that ends without an answer has either changed the remote, and it is said that it
//! may have, or it has not. A remote that changed after a push that failed as any request does is the one thing that must never
//! be seen here.
//!
//! The server gives Git what it has read, as one does that passes on what comes in.

use super::*;
use std::cell::RefCell;
use std::ffi::c_int;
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
    fn push_of(&self, bytes: usize) -> Ended {
        self.push_of_how(bytes, "")
    }

    fn push_of_how(&self, bytes: usize, how: &str) -> Ended {
        std::fs::write(self.server.root.join("take"), format!("{bytes} {how}")).unwrap();
        let (seen, before) = (self.taken().len(), run_git(&self.bare, &["rev-parse", "main"]));
        let location = self.git.open(&self.work).unwrap();
        let said = self.git.push_with_progress(&location, "main", Some("origin"), None, &Cancel::new(), None);
        let began = Instant::now();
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
        let all = self.push_of(usize::MAX >> 1);
        all.is_true(what);
        assert!(all.changed, "{what}: {all:?}");
        all.came
    }
}

/// The server closes the connection after so many bytes: all of them and the end of the request, all of them, and each number
/// down to 40 less, which is before the checksum of a pack with names of either length.
///
/// These pushes are so short that all of one is in the buffers on the way before the client is told that the connection has ended,
/// also when the server read half of it or nothing. So with every client all of them may have arrived, as far as it can know.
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
            let ended = place.push_of(all - less);
            ended.is_true(&what);
            assert_eq!((ended.came, ended.changed), (all - less, less == 0), "{what}: {ended:?}");
            unsure += usize::from(ended.is_unsure());
        }
        println!("EVIDENCE|push at its last bytes|{what}|{all} bytes, {unsure} of 43 may have arrived");
    });
}

// `streams/socket.h`
const STOP: c_int = 0;
const PUSH_SENDING: c_int = 5;

unsafe extern "C" {
    fn git_server_wait_set_callback(callback: Option<extern "C" fn(c_int, c_int) -> c_int>);
}

thread_local! {
    /// The server that a push of this thread waits for, and whether something of the push may be out.
    static BETWEEN: RefCell<(Option<harness::Taking>, bool)> = RefCell::default();
}

/// Between libgit2 and the engine, which gives the answers. Before each write of a push libgit2 asks whether it may go on: then the
/// server gets time to take what is out, and to end the connection before the next write when that was enough for it.
extern "C" fn between(what: c_int, value: c_int) -> c_int {
    BETWEEN.with(|between| {
        let (server, is_out) = &mut *between.borrow_mut();
        match what {
            STOP if *is_out && server.as_ref().is_some_and(harness::Taking::has_ended) => *server = None,
            STOP => (),
            4..=8 => *is_out = what == PUSH_SENDING,
            _ => (),
        }
    });
    sgd_core::server_wait_answer_for_tests(what, value)
}

fn noise(bytes: usize, mut seed: u64) -> Vec<u8> {
    let next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 32) as u8
    };
    std::iter::repeat_with(next).take(bytes).collect()
}

/// The parts in which libgit2 hands the pack of what `main` has and `origin` lacks to its transport.
fn parts(place: &Place) -> Vec<usize> {
    let repo = git2::Repository::open(&place.work).unwrap();
    let mut walk = repo.revwalk().unwrap();
    walk.push_ref("refs/heads/main").unwrap();
    let there = run_git(&place.bare, &["rev-parse", "main"]);
    walk.hide(repo.revparse_single(there.trim()).unwrap().id()).unwrap();
    let mut pack = repo.packbuilder().unwrap();
    pack.insert_walk(&mut walk).unwrap();
    let mut parts = Vec::new();
    let each = |part: &[u8]| {
        parts.push(part.len());
        true
    };
    pack.foreach(each).unwrap();
    parts
}

/// A place with more than a megabyte to push, whose pack ends with a part of exactly `length` bytes.
fn place_with_last_part(name: &str, secure: bool, length: usize) -> Place {
    let place = Place::new(name, secure, &TAKES);
    std::fs::write(place.work.join("a-large.bin"), noise(1_200_000, 3)).unwrap();
    run_git(&place.work, &["add", "a-large.bin"]);
    run_git(&place.work, &["commit", "--quiet", "-m", "large"]);
    // (some small objects come before and after that file: with too much of it they get a part of their own)
    let mut bytes = length - 600;
    for _ in 0..12 {
        std::fs::write(place.work.join("z-last.bin"), noise(bytes, 5)).unwrap();
        run_git(&place.work, &["add", "z-last.bin"]);
        run_git(&place.work, &["commit", "--quiet", "--amend", "-m", "large"]);
        let last = *parts(&place).last().unwrap();
        if last == length {
            return place;
        }
        bytes = (bytes + length) - last;
    }
    panic!("no pack that ends with a part of {length} bytes: {:?}", parts(&place));
}

/// A push of more than a megabyte. What a pack ends with goes to the transport in one part with what was collected before it, of up
/// to 64 KB, and WinHTTP's client writes a part of more than 4096 bytes at once, with what a chunk has before and behind it. With
/// 65,530 bytes and with one less, the server has all of the push before the last bytes behind that chunk are written. The server
/// resets the connection as soon as it has so many bytes: all, and each number down to 21 less, which is before the checksum.
#[test]
fn a_push_whose_last_part_is_long_is_not_told_as_one_that_did_not_arrive() {
    gated!();
    let lengths = [4095, 4096, 4097, 30_000, 65_528, 65_529, 65_530, 65_536];
    let rows: Vec<_> = lengths.iter().map(|length| (false, *length)).chain([(true, 65_530)]).collect();
    side_by_side(&rows, |&(secure, length)| {
        let place = place_with_last_part("long-last-part", secure, length);
        let what = format!("last part {length}, https {secure}");
        let all = place.push_of_all(&what);
        let chunks = harness::Taking::of(&place.server).last();
        // (a chunk may begin with a byte of the part before)
        let mut ends = chunks[1..].iter().rev().scan(0, |sum, chunk| {
            *sum += chunk;
            Some(*sum)
        });
        assert!(all > 1 << 20 && ends.any(|end| end == length || end == length + 1), "{what}: {chunks:?}");
        // SAFETY: a plain function that lives as long as the process, and hands on what it is not asked for
        unsafe { git_server_wait_set_callback(Some(between)) };
        for less in 0..=if length > 65_528 { 21 } else { 1 } {
            let what = format!("{what}, {less} less than {all}");
            BETWEEN.set((Some(harness::Taking::of(&place.server)), false));
            let ended = place.push_of_how(all - less, "reset");
            BETWEEN.take();
            ended.is_true(&what);
            assert_eq!((ended.came, ended.changed), (all - less, less == 0), "{what}: {ended:?}");
            println!("EVIDENCE|long last part|{what}|may have arrived {}|{:?}", ended.is_unsure(), ended.said);
        }
    });
}

/// The checksum of a pack is 32 bytes long there.
#[test]
fn with_sha256_names() {
    gated!();
    harness::these_with_sha256_names(&["last_part::"], &[]);
}

/// Probe, not for joining: how long a push of 100 MB takes. `SGD_WHICH` names the build.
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
    // (the first one warms the caches and does not count)
    for (round, secure) in [("warm", false), ("1", false), ("1", true), ("2", false), ("2", true)] {
        let place = Place::from(&made, "hundred", secure, &[]);
        let began = Instant::now();
        place.push().unwrap();
        let took = began.elapsed().as_secs_f64();
        assert!(place.arrived());
        let server = std::fs::read_to_string(format!("{}.uploads", place.server.log.display())).unwrap();
        println!("MEASURE | {which} | https {secure} | {round} | {took:.3} s | {}", server.lines().last().unwrap());
    }
}
