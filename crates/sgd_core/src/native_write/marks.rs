//! For the tests that time a write: when each step of it was done, so that a slow run names the step. Nothing is noted unless
//! the thread was asked to ([`start`]).

use std::cell::RefCell;
use std::fmt::Write;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

thread_local! {
    static MARKS: RefCell<Option<(Instant, String)>> = const { RefCell::new(None) };
}

/// From now on this thread notes the steps of its writes.
#[doc(hidden)]
pub fn start() {
    MARKS.set(Some((Instant::now(), String::new())));
}

/// The steps since [`start`], each with the milliseconds from there to its end. Nothing more is noted.
#[doc(hidden)]
pub fn take() -> String {
    MARKS.take().map_or_else(String::new, |(_, steps)| steps.trim_end_matches(", ").to_string())
}

#[doc(hidden)]
pub fn mark(step: &str) {
    MARKS.with_borrow_mut(|marks| {
        if let Some((started, steps)) = marks {
            let _ = write!(steps, "{step} {:.1}, ", started.elapsed().as_secs_f64() * 1000.0);
        }
    });
}

/// (Probe.) How often something was done since [`clocks`] was asked last, and how long that took on all threads together.
pub struct Clock {
    name: &'static str,
    count: AtomicU64,
    nanos: AtomicU64,
}

impl Clock {
    const fn new(name: &'static str) -> Clock {
        Clock { name, count: AtomicU64::new(0), nanos: AtomicU64::new(0) }
    }

    pub(crate) fn run<T>(&self, work: impl FnOnce() -> T) -> T {
        let begun = Instant::now();
        let done = work();
        self.count.fetch_add(1, Relaxed);
        self.nanos.fetch_add(begun.elapsed().as_nanos() as u64, Relaxed);
        done
    }
}

pub static WRITTEN_OUT: Clock = Clock::new("objects written out");
pub static FLUSHED: Clock = Clock::new("files flushed");
pub static LOOKED: Clock = Clock::new("working file looked at before it is read");
pub static READ: Clock = Clock::new("working file read");
pub static STORED: Clock = Clock::new("object stored (with its writing out)");
pub static MEANT: Clock = Clock::new("entry looked for");
pub static ENTERED: Clock = Clock::new("entry put into the index");
pub static ASKED: Clock = Clock::new("file asked by its name");
pub static LISTED: Clock = Clock::new("folder listed");
pub static PROVED: Clock = Clock::new("file read for the proof");
pub static BLOB: Clock = Clock::new("blob read for a file");
pub static SECOND: Clock = Clock::new("second look");
pub static DELETED: Clock = Clock::new("old file removed");
pub static CREATED: Clock = Clock::new("file created");
pub static FILLED: Clock = Clock::new("file filled");
pub static CLOSED: Clock = Clock::new("file closed");

/// The clocks that ran since the last time, and back to nothing.
#[doc(hidden)]
pub fn clocks() -> String {
    let all = [
        &WRITTEN_OUT,
        &FLUSHED,
        &LOOKED,
        &READ,
        &STORED,
        &MEANT,
        &ENTERED,
        &ASKED,
        &LISTED,
        &PROVED,
        &BLOB,
        &SECOND,
        &DELETED,
        &CREATED,
        &FILLED,
        &CLOSED,
    ];
    let mut text = String::new();
    for clock in all {
        let (count, nanos) = (clock.count.swap(0, Relaxed), clock.nanos.swap(0, Relaxed));
        if count > 0 {
            let _ = write!(text, "{} {count} times {:.1}, ", clock.name, nanos as f64 / 1e6);
        }
    }
    text.trim_end_matches(", ").to_string()
}

/// (Probe.) Whether `SGD_TRY` names this other way.
pub fn tries(what: &str) -> bool {
    static ALL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ALL.get_or_init(|| std::env::var("SGD_TRY").unwrap_or_default()).split(',').any(|one| one == what)
}

/// (Probe.) For the measuring programs: the steps of what was just done, in one line.
#[doc(hidden)]
pub fn say(cell: &str) {
    let tried = std::env::var("SGD_TRY").unwrap_or_default();
    println!("STEPS|{cell}|{}|{}|{}", if tried.is_empty() { "as it is" } else { &tried }, take(), clocks());
}

/// A rename that had to be tried again (`tries` counts the refused ones).
pub(crate) fn tried_again(step: &str, tries: usize) {
    if tries > 0 {
        mark(&format!("{step} refused {tries} times until"));
    }
}
