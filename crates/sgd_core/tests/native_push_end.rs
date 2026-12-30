//! What libgit2 says of the request with a push (`network_wait.rs`) beside what became of the remote. The application pushes a
//! branch and tags, never a deletion, and it can't stop between two writes of one request. Here libgit2 is asked itself: it
//! deletes branches, which needs no pack, so the server takes the push at the end of the list, or makes tags, with a pack that has
//! no object; and it is stopped, or held up, at each place where it asks something. (The pushes of the application itself that
//! end close to their end are in `native_push_connection/last_part.rs`.)
//!
//! "Nothing of the push is out" beside a remote that has changed is the one thing that must never be seen.
//!
//! Gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, on 127.0.0.1 only, like `native_transport.rs`. A program of its own, because
//! it answers what libgit2 asks in place of the engine.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, Server, Taking, run_git, serial, side_by_side};
use std::cell::RefCell;
use std::ffi::c_int;
use std::path::PathBuf;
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
    /// Before each write but the first the server gets time to take what is out, and to end the connection when it has enough.
    waits: bool,
    server: Taking,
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
                if talk.waits && talk.news.last() == Some(&PUSH_SENDING) {
                    talk.waits = !talk.server.has_ended();
                }
                c_int::from(talk.stop_at.is_some_and(|at| talk.asked > at))
            }
            PUSH_NOTHING | PUSH_SENDING | PUSH_SENT | PUSH_CLOSED => {
                talk.news.push(what);
                0
            }
            PUSH_KEEP => talk.keep,
            LIMIT | LEAST_TLS => value,
            _ => 0,
        }
    })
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
    /// How many references it was to change, and how many are as before.
    all: usize,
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
        let refspecs: Vec<_> = self.names.iter().map(|name| format!(":refs/heads/{name}")).collect();
        let ended = self.push(&refspecs, take, talk, || self.left());
        if ended.left < ended.all {
            self.put_back();
        }
        ended
    }

    /// Makes tags of a commit that is there: the push has a list, and a pack without an object.
    fn tag(&self, names: &[String], take: &str, talk: Talk) -> Ended {
        let refspecs: Vec<_> = names.iter().map(|name| format!("refs/heads/main:refs/tags/{name}")).collect();
        let made = || run_git(&self.bare, &["for-each-ref", "refs/tags"]).lines().count();
        let ended = self.push(&refspecs, take, talk, || names.len() - made());
        if ended.left < ended.all {
            harness::remove_all(&self.bare.join("refs/tags"));
        }
        assert_eq!(made(), 0);
        ended
    }

    fn push(&self, refspecs: &[String], take: &str, mut talk: Talk, left: impl Fn() -> usize) -> Ended {
        std::fs::write(self.server.root.join("take"), take).unwrap();
        let taken = PathBuf::from(format!("{}.taken", self.server.log.display()));
        let read = || std::fs::read_to_string(&taken).unwrap_or_default();
        let is_reading = || read().lines().last() == Some("reads");
        let (seen, stops) = (read().lines().count(), talk.stop_at.is_some());
        talk.server = Taking::of(&self.server);
        TALK.with(|own| *own.borrow_mut() = talk);
        let repo = git2::Repository::open(&self.work).unwrap();
        // SAFETY: a plain function that lives as long as the process; nothing else in this program sets one
        unsafe { git_server_wait_set_callback(Some(answer)) };
        let said = repo.find_remote("origin").unwrap().push(refspecs, None);
        std::thread::sleep(Duration::from_millis(if stops { 100 } else { 0 }));
        let began = Instant::now();
        while is_reading() {
            assert!(began.elapsed() < Duration::from_secs(60), "the server does not end");
            std::thread::sleep(Duration::from_millis(5));
        }
        let came = read().lines().skip(seen).filter_map(|line| line.parse().ok()).max().unwrap_or(0);
        let talk = TALK.with(RefCell::take);
        let said = said.map_err(|error| error.to_string());
        Ended { all: refspecs.len(), left: left(), came, said, news: talk.news, asked: talk.asked }
    }
}

impl Ended {
    /// Whether the push has arrived, and that what was said fits to it.
    #[track_caller]
    fn has_arrived(&self, what: &str) -> bool {
        assert!(self.left == 0 || self.left == self.all, "{what}: some of it arrived: {self:?}");
        let may_have = !matches!(self.news.last(), None | Some(&PUSH_NOTHING));
        assert!(self.left > 0 || may_have, "{what}: it arrived, and nothing was said to be out: {self:?}");
        assert!(self.said.is_err() || self.left == 0, "{what}: said to have arrived, and it did not: {self:?}");
        self.left == 0
    }
}

fn names(count: usize) -> Vec<String> {
    (0..count).map(|number| format!("gone-{number:04}")).collect()
}

/// Names for a push of exactly `whole` bytes. `length` is that of one with so many of them.
fn names_for(whole: usize, length: impl Fn(usize) -> usize) -> Vec<String> {
    let (one, two) = (length(1), length(2));
    // (the first line has more to say than the others)
    let (first, line) = (one, two - one);
    let count = 1 + (whole - first) / (line + 30);
    let mut names = names(count);
    for at in 0..whole - first - (count - 1) * line {
        names[at % count].push('x');
    }
    names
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
        assert!(all.has_arrived("all") && all.came > 4096, "{all:?}");
        for less in 0..=40 {
            for how in ["", " reset"] {
                let what = format!("collected {keep}, {less} less than {}{how}", all.came);
                let take = format!("{}{how}", all.came - less);
                let ended = branches.delete(&take, Talk { keep, ..Talk::default() });
                assert_eq!(ended.has_arrived(&what), less == 0, "{what}: {ended:?}");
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
            gone += usize::from(ended.has_arrived(&what));
            if ended.asked <= at {
                break;
            }
            at += 1;
        }
        println!("EVIDENCE|deletions stopped|collected {keep}|{at} questions, gone after {gone} of them");
        assert!(at > 2 && gone > 0, "{at} questions, gone after {gone}");
    });
}

/// A list of this length was given to WinHTTP with what a chunk has around it in two parts, and all of the list was in the first.
/// The server has it then, and resets the connection before the second part is written. (Now the last byte of the list goes out
/// later, by itself: README.md of `libgit2-sys`, patch 143.)
#[test]
fn deletions_whose_connection_ends_behind_the_list_may_be_gone() {
    gated!();
    for whole in [65_530, 65_529] {
        let length = |count| Branches::new("behind-the-list", names(count)).delete(ALL, Talk::default()).came;
        let branches = Branches::new("behind-the-list", names_for(whole, length));
        let ended = branches.delete(&format!("{whole} reset"), Talk { waits: true, ..Talk::default() });
        assert_eq!(ended.came, whole, "{ended:?}");
        assert!(ended.has_arrived("behind the list"), "{ended:?}");
        println!("EVIDENCE|deletions behind the list|{whole}|{:?}|{:?}", ended.news, ended.said);
    }
}

/// Tags of a commit that the server has: after the list comes a pack without an object, 32 bytes long (44 with SHA-256 names), and
/// without that the server makes none. WinHTTP's client collects up to 4096 bytes, so the pack comes before, across and behind the
/// end of these, or after a list that it writes at once. The server resets the connection when it has all of the push, all but its
/// last byte, or the list.
#[test]
fn tags_whose_connection_ends_with_their_pack_may_have_arrived() {
    gated!();
    let pack = 12 + harness::id_digits() / 2;
    let near = (4095..=4099).chain([4096 + pack - 13, 4096 + pack - 1, 4096 + pack, 4097 + pack, 4098 + pack]);
    let wholes: Vec<usize> = near.chain([65_529 + pack, 65_530 + pack]).collect();
    side_by_side(&wholes, |&whole| {
        let branches = Branches::new(&format!("tags-{whole}"), Vec::new());
        let names = names_for(whole, |count| branches.tag(&names(count), ALL, Talk::default()).came);
        for less in [0, 1, pack] {
            let what = format!("{less} less than {whole}");
            let ended =
                branches.tag(&names, &format!("{} reset", whole - less), Talk { waits: true, ..Talk::default() });
            assert_eq!(ended.came, whole - less, "{what}: {ended:?}");
            assert_eq!(ended.has_arrived(&what), less == 0, "{what}: {ended:?}");
            println!("EVIDENCE|tags|{what}|{:?}|{:?}", ended.news, ended.said);
        }
    });
}

#[test]
fn with_sha256_names() {
    gated!();
    harness::again_with_sha256_names(&[]);
}
