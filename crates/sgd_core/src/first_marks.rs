//! (Probe, not for joining.) When each step of a status was done, from every thread, and how often and how long small steps ran
//! on all threads together. `SGD_TRY` names other ways of a step.

use std::fmt::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

static STEPS: Mutex<Option<(Instant, Vec<(String, f64)>)>> = Mutex::new(None);

pub fn start() {
    *STEPS.lock().unwrap() = Some((Instant::now(), Vec::new()));
}

pub fn mark(step: &str) {
    if let Some((begun, steps)) = &mut *STEPS.lock().unwrap() {
        steps.push((step.to_string(), begun.elapsed().as_secs_f64() * 1000.0));
    }
}

pub fn take() -> Vec<(String, f64)> {
    STEPS.lock().unwrap().take().map(|(_, steps)| steps).unwrap_or_default()
}

pub struct Clock {
    pub name: &'static str,
    count: AtomicU64,
    nanos: AtomicU64,
}

impl Clock {
    const fn new(name: &'static str) -> Clock {
        Clock { name, count: AtomicU64::new(0), nanos: AtomicU64::new(0) }
    }

    pub fn run<T>(&self, work: impl FnOnce() -> T) -> T {
        let begun = Instant::now();
        let done = work();
        self.count.fetch_add(1, Relaxed);
        self.nanos.fetch_add(begun.elapsed().as_nanos() as u64, Relaxed);
        done
    }
}

pub static LIST: Clock = Clock::new("folder listed");
pub static RULES: Clock = Clock::new(".gitignore asked for");
pub static LOOK: Clock = Clock::new("entries of a folder compared (with the .gitignore)");
pub static WAIT: Clock = Clock::new("worker waits for work");
pub static CHECKSUM: Clock = Clock::new("checksum of the index");
pub static PARSE: Clock = Clock::new("entries of the index");
pub static INDEX_FILE: Clock = Clock::new("index file read");
pub static FOLD: Clock = Clock::new("table of names in any capitals");
pub static SETTLED: Clock = Clock::new("file opened for its change time");
pub static HASH: Clock = Clock::new("file read and hashed");
pub static CLASS: Clock = Clock::new("conversion of a file told");

pub fn clocks() -> String {
    let all = [&INDEX_FILE, &PARSE, &CHECKSUM, &FOLD, &LIST, &RULES, &LOOK, &WAIT, &CLASS, &SETTLED, &HASH];
    let mut text = String::new();
    for clock in all {
        let (count, nanos) = (clock.count.swap(0, Relaxed), clock.nanos.swap(0, Relaxed));
        if count > 0 {
            let _ = write!(text, "{}: {count} times {:.1}; ", clock.name, nanos as f64 / 1e6);
        }
    }
    text
}

/// Whether `SGD_TRY` names this other way (asked each time: a test sets it between two turns).
pub fn tries(what: &str) -> bool {
    TRY.lock().unwrap().get_or_insert_with(from_outside).split(',').any(|one| one == what)
}

pub fn number(what: &str) -> Option<usize> {
    let mut ways = TRY.lock().unwrap();
    ways.get_or_insert_with(from_outside)
        .split(',')
        .find_map(|one| one.strip_prefix(what)?.strip_prefix('=')?.parse().ok())
}

static TRY: Mutex<Option<String>> = Mutex::new(None);

fn from_outside() -> String {
    std::env::var("SGD_TRY").unwrap_or_default()
}

pub fn try_other(ways: &str) {
    *TRY.lock().unwrap() = Some(ways.to_string());
}
