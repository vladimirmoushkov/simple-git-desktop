//! A push that ends close to its end. The server has it only when the last byte of the pack's checksum is there, and what comes
//! then is lost with the connection. So a push that ends without an answer has either changed the remote, and it is said that it
//! may have, or it has not. A remote that changed after a push that failed as any request does is the one thing that must never
//! be seen here.
//!
//! The server gives Git what it has read, as one does that passes on what comes in.

use super::*;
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
        std::fs::write(self.server.root.join("take"), bytes.to_string()).unwrap();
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

/// The checksum of a pack is 32 bytes long there.
#[test]
fn with_sha256_names() {
    gated!();
    harness::these_with_sha256_names(&["last_part::"], &[]);
}
