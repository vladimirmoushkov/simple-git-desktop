//! For the tests that time a write: when each step of it was done, so that a slow run names the step. Nothing is noted unless
//! the thread was asked to ([`start`]).

use std::cell::RefCell;
use std::fmt::Write;
use std::time::Instant;

thread_local! {
    static MARKS: RefCell<Option<(Instant, String)>> = const { RefCell::new(None) };
}

/// (Probe.) Whether `SGD_TRY` names this other way.
pub fn tries(what: &str) -> bool {
    static ALL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ALL.get_or_init(|| std::env::var("SGD_TRY").unwrap_or_default()).split(',').any(|one| one == what)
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

pub(crate) fn mark(step: &str) {
    MARKS.with_borrow_mut(|marks| {
        if let Some((started, steps)) = marks {
            let _ = write!(steps, "{step} {:.0}, ", started.elapsed().as_secs_f64() * 1000.0);
        }
    });
}

/// A rename that had to be tried again (`tries` counts the refused ones).
pub(crate) fn tried_again(step: &str, tries: usize) {
    if tries > 0 {
        mark(&format!("{step} refused {tries} times until"));
    }
}
