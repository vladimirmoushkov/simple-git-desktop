//! For the tests that time a write: when each step of it was done, so that a slow run names the step. Nothing is noted unless
//! the thread was asked to ([`start`]).

use std::cell::RefCell;
use std::time::Instant;

/// When the notes began, and each step with the milliseconds from there to its end.
type Marks = (Instant, Vec<(String, f64)>);

thread_local! {
    static MARKS: RefCell<Option<Marks>> = const { RefCell::new(None) };
}

/// (Probe.) Whether `SGD_TRY` names this other way.
pub fn tries(what: &str) -> bool {
    static ALL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ALL.get_or_init(|| std::env::var("SGD_TRY").unwrap_or_default()).split(',').any(|one| one == what)
}

type Spent = std::collections::BTreeMap<&'static str, (std::time::Duration, u32)>;
static SPENT: std::sync::Mutex<Spent> = std::sync::Mutex::new(Spent::new());

/// (Probe.) The time since `from` was spent on `what`, by any thread. What comes next begins now.
pub fn spent(what: &'static str, from: &mut std::time::Instant) {
    let now = std::time::Instant::now();
    let mut all = SPENT.lock().unwrap_or_else(|e| e.into_inner());
    let one = all.entry(what).or_default();
    *one = (one.0 + (now - *from), one.1 + 1);
    drop(all);
    *from = std::time::Instant::now();
}

/// (Probe.) What all threads spent, in milliseconds together, and how often.
pub fn take_spent() -> String {
    let all = std::mem::take(&mut *SPENT.lock().unwrap_or_else(|e| e.into_inner()));
    let one = |(what, (time, count)): (&&str, &(std::time::Duration, u32))| {
        format!("{what} {:.1} ({count})", time.as_secs_f64() * 1000.0)
    };
    all.iter().map(one).collect::<Vec<_>>().join(", ")
}

/// (Probe.) The number that `SGD_TRY` gives this kind of threads: `look-4`.
pub fn threads(kind: &str) -> Option<usize> {
    [1, 2, 4, 8].into_iter().find(|count| tries(&format!("{kind}-{count}")))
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

pub fn mark(step: &str) {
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
