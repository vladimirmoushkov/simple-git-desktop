//! For the tests that time a write: when each step of it was done, so that a slow run names the step. Nothing is noted unless
//! the thread was asked to ([`start`]).

use std::cell::RefCell;
use std::time::Instant;

/// The probe: the old files that were kept open, and those that were looked at again and deleted through that handle.
pub static KEPT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub static USED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// And the files that were read because of what their blobs may be.
pub static READ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// When the notes began, and each step with the milliseconds from there to its end.
type Marks = (Instant, Vec<(String, f64)>);

thread_local! {
    static MARKS: RefCell<Option<Marks>> = const { RefCell::new(None) };
}

/// From now on this thread notes the steps of its writes.
#[doc(hidden)]
pub fn start() {
    MARKS.set(Some((Instant::now(), Vec::new())));
}

/// The steps since [`start`], each with the milliseconds from there to its end. Nothing more is noted.
#[doc(hidden)]
pub fn take() -> String {
    let steps = MARKS.take().map(|(_, steps)| steps).unwrap_or_default();
    steps.iter().map(|(step, ended)| format!("{step} {ended:.1}")).collect::<Vec<_>>().join(", ")
}

pub(crate) fn mark(step: &str) {
    MARKS.with_borrow_mut(|marks| {
        let Some((started, steps)) = marks else { return };
        let ended = started.elapsed().as_secs_f64() * 1000.0;
        match steps.last_mut().filter(|(last, _)| last == step) {
            // (a step for each file or object is one)
            Some(last) => last.1 = ended,
            None => steps.push((step.to_string(), ended)),
        }
    });
}

/// A rename that had to be tried again (`tries` counts the refused ones).
pub(crate) fn tried_again(step: &str, tries: usize) {
    if tries > 0 {
        mark(&format!("{step} refused {tries} times until"));
    }
}
