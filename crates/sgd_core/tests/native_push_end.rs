//! What libgit2 says of the request with a push (`network_wait.rs`) beside what became of the remote. The application pushes a
//! branch and tags, never a deletion, and it can't stop between two writes of one request. Here libgit2 is asked itself: it
//! deletes branches, which needs no pack, so the server takes the push at the end of the list; and it is stopped, or held up, at
//! each place where it asks or says something.
//!
//! "Nothing of the push is out" beside a remote that has changed is the one thing that must never be seen.
//!
//! Gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, on 127.0.0.1 only, like `native_transport.rs`. A program of its own, because
//! it answers what libgit2 asks in place of the engine.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, Server, run_git, serial, side_by_side};
use std::cell::RefCell;
use std::ffi::c_int;
use std::path::{Path, PathBuf};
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

// `streams/socket.h`
const STOP: c_int = 0;
const LIMIT: c_int = 1;
const PUSH_NOTHING: c_int = 4;
const PUSH_SENDING: c_int = 5;
const PUSH_SENT: c_int = 6;
const PUSH_KEEP: c_int = 7;
const PUSH_CLOSED: c_int = 8;
const LEAST_TLS: c_int = 10;

unsafe extern "C" {
    fn git_server_wait_set_callback(callback: Option<extern "C" fn(c_int, c_int) -> c_int>);
}

/// One push, for the thread that makes it.
#[derive(Default)]
struct Talk {
    /// How many bytes of a push are collected before it goes in pieces.
    keep: c_int,
    /// The question at which it is stopped, and how many there were.
    stop_at: Option<usize>,
    asked: usize,
    /// The news of the push, from the first.
    news: Vec<c_int>,
    /// Where the server writes down that it has ended. Each news but the first that something goes out waits for that.
    waits_for: Option<PathBuf>,
}

thread_local! {
    static TALK: RefCell<Talk> = RefCell::default();
}

extern "C" fn answer(what: c_int, value: c_int) -> c_int {
    TALK.with(|talk| {
        let mut talk = talk.borrow_mut();
        match what {
            STOP => {
                talk.asked += 1;
                c_int::from(talk.stop_at.is_some_and(|at| talk.asked > at))
            }
            PUSH_NOTHING | PUSH_SENDING | PUSH_SENT | PUSH_CLOSED => {
                let again = what == PUSH_SENDING && talk.news.last() == Some(&PUSH_SENDING);
                talk.news.push(what);
                if let Some(taken) = talk.waits_for.as_ref().filter(|_| again) {
                    let began = Instant::now();
                    while is_reading(taken) && began.elapsed() < Duration::from_secs(60) {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    std::thread::sleep(Duration::from_millis(300));
                }
                0
            }
            PUSH_KEEP => talk.keep,
            LIMIT | LEAST_TLS => value,
            _ => 0,
        }
    })
}

/// A push has begun, and the server has not ended it.
fn is_reading(taken: &Path) -> bool {
    std::fs::read_to_string(taken).is_ok_and(|text| text.lines().last() == Some("reads"))
}

/// The branches `gone-0000`... of a repository on a server that reads as much of a push as it is told, all to be deleted.
struct Branches {
    server: Server,
    _scratch: Scratch,
    bare: PathBuf,
    work: PathBuf,
    names: Vec<String>,
}

#[derive(Debug)]
struct Ended {
    left: usize,
    came: usize,
    said: Result<(), String>,
    news: Vec<c_int>,
    asked: usize,
}

impl Branches {
    fn new(name: &str, names: Vec<String>) -> Branches {
        let scratch = Scratch::new(name);
        let work = scratch.work("work");
        let server = harness::backend(name, &["--take-of-push", "take"]);
        let bare = server.root.join("a.git");
        run_git(&server.root, &["init", "--quiet", "--bare", "--initial-branch=main", "a.git"]);
        run_git(&work, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
        run_git(&work, &["remote", "add", "origin", &format!("http://127.0.0.1:{}/a.git", server.port)]);
        let branches = Branches { server, _scratch: scratch, bare, work, names };
        branches.put_back();
        branches
    }

    /// All are there (packed: as files the names of some would be too long for Windows).
    fn put_back(&self) {
        let commit = run_git(&self.work, &["rev-parse", "HEAD"]);
        let mut lines: Vec<String> = self.names.iter().map(|name| format!("{commit} refs/heads/{name}\n")).collect();
        lines.push(format!("{commit} refs/heads/main\n"));
        lines.sort();
        std::fs::write(self.bare.join("packed-refs"), format!("# pack-refs with: sorted \n{}", lines.concat()))
            .unwrap();
        assert_eq!(self.left(), self.names.len());
    }

    fn left(&self) -> usize {
        run_git(&self.bare, &["for-each-ref", "refs/heads/gone-*"]).lines().count()
    }

    /// Deletes them all; the server closes the connection when it has read `take`.
    fn delete(&self, take: &str, talk: Talk) -> Ended {
        std::fs::write(self.server.root.join("take"), take).unwrap();
        let taken = PathBuf::from(format!("{}.taken", self.server.log.display()));
        let read = || std::fs::read_to_string(&taken).unwrap_or_default();
        let (seen, stops) = (read().lines().count(), talk.stop_at.is_some());
        TALK.with(|own| *own.borrow_mut() = talk);
        let repo = git2::Repository::open(&self.work).unwrap();
        // SAFETY: a plain function that lives as long as the process; nothing else in this program sets one
        unsafe { git_server_wait_set_callback(Some(answer)) };
        let refspecs: Vec<String> = self.names.iter().map(|name| format!(":refs/heads/{name}")).collect();
        let said = repo.find_remote("origin").unwrap().push(&refspecs, None);
        std::thread::sleep(Duration::from_millis(if stops { 100 } else { 0 }));
        let began = Instant::now();
        while is_reading(&taken) {
            assert!(began.elapsed() < Duration::from_secs(60), "the server does not end");
            std::thread::sleep(Duration::from_millis(5));
        }
        let came = read().lines().skip(seen).filter_map(|line| line.parse().ok()).max().unwrap_or(0);
        let left = self.left();
        if left < self.names.len() {
            self.put_back();
        }
        let talk = TALK.with(RefCell::take);
        Ended { left, came, said: said.map_err(|error| error.to_string()), news: talk.news, asked: talk.asked }
    }

    /// Whether they are gone, and that what was said fits to it.
    #[track_caller]
    fn are_gone(&self, ended: &Ended, what: &str) -> bool {
        assert!(ended.left == 0 || ended.left == self.names.len(), "{what}: some are gone: {ended:?}");
        let may_be_gone = !matches!(ended.news.last(), None | Some(&PUSH_NOTHING));
        assert!(ended.left > 0 || may_be_gone, "{what}: gone, and said to be there: {ended:?}");
        assert!(ended.said.is_err() || ended.left == 0, "{what}: there, and said to be gone: {ended:?}");
        ended.left == 0
    }
}

fn names(count: usize) -> Vec<String> {
    (0..count).map(|number| format!("gone-{number:04}")).collect()
}

/// More than any push has: the server reads it to its end.
const ALL: &str = "1000000000";
/// How many bytes are collected: a megabyte (the push is one request), or none (it goes in pieces).
const KEEPS: [c_int; 2] = [1 << 20, 0];

/// A list of deletions alone that is longer than 4 KB. The server ends the connection after so many bytes: all of them and the
/// end of the request, all of them, and each number down to 40 less.
#[test]
fn deletions_that_end_at_their_last_bytes_are_not_told_as_not_arrived() {
    gated!();
    side_by_side(&KEEPS, |&keep| {
        let branches = Branches::new(&format!("deletions-{keep}"), names(60));
        let all = branches.delete(ALL, Talk { keep, ..Talk::default() });
        assert!(branches.are_gone(&all, "all") && all.came > 4096, "{all:?}");
        for less in 0..=40 {
            for how in ["", " reset"] {
                let what = format!("collected {keep}, {less} less than {}{how}", all.came);
                let take = format!("{}{how}", all.came - less);
                let ended = branches.delete(&take, Talk { keep, ..Talk::default() });
                assert_eq!(branches.are_gone(&ended, &what), less == 0, "{what}: {ended:?}");
            }
        }
    });
}

/// Stopped at each question whether it may go on, until none is left: before the list, between the writes, while the end is
/// written and while the answer is awaited.
#[test]
fn deletions_that_are_stopped_anywhere_are_there_or_may_be_gone() {
    gated!();
    side_by_side(&KEEPS, |&keep| {
        let branches = Branches::new(&format!("stopped-{keep}"), names(60));
        let (mut at, mut gone) = (0, 0);
        loop {
            let what = format!("collected {keep}, stopped at question {at}");
            let ended = branches.delete(ALL, Talk { keep, stop_at: Some(at), ..Talk::default() });
            gone += usize::from(branches.are_gone(&ended, &what));
            if ended.asked <= at {
                break;
            }
            at += 1;
        }
        println!("EVIDENCE|deletions stopped|collected {keep}|{at} questions, gone after {gone} of them");
        assert!(at > 2 && gone > 0, "{at} questions, gone after {gone}");
    });
}

/// WinHTTP is given a list of this length, with what a chunk has around it, in two parts, and all of the list is in the first.
/// The server has it then, and resets the connection before the second part is written.
#[test]
fn deletions_whose_connection_ends_behind_the_list_may_be_gone() {
    gated!();
    for whole in [65_530, 65_529] {
        let length = |count| Branches::new("behind-the-list", names(count)).delete(ALL, Talk::default()).came;
        let (one, two) = (length(1), length(2));
        // (the first line has more to say than the others)
        let (first, line) = (one, two - one);
        let count = 1 + (whole - first) / (line + 30);
        let mut names = names(count);
        for at in 0..whole - first - (count - 1) * line {
            names[at % count].push('x');
        }
        let branches = Branches::new("behind-the-list", names);
        let taken = PathBuf::from(format!("{}.taken", branches.server.log.display()));
        let ended = branches.delete(&format!("{whole} reset"), Talk { waits_for: Some(taken), ..Talk::default() });
        assert_eq!(ended.came, whole, "{ended:?}");
        assert!(branches.are_gone(&ended, "behind the list"), "{ended:?}");
        println!("EVIDENCE|deletions behind the list|{whole}|{:?}|{:?}", ended.news, ended.said);
    }
}

#[test]
fn with_sha256_names() {
    gated!();
    harness::again_with_sha256_names(&[]);
}
