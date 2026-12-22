//! One status scan per checkout at a time, with at most one waiting.
//!
//! A refresh that starts while another scan of the same checkout runs would double the work (2.2-5.6 s each at 100,000
//! files), and the older scan's answer is out of date the moment the newer request exists. So:
//!
//! - the first request runs its scan;
//! - a request that arrives while a scan runs waits for the next one, and every request that arrives meanwhile shares
//!   that one waiting scan (at most one waits);
//! - a running scan that a newer request supersedes is told so (`stop`), and stops at its next checkpoint; its own caller
//!   then waits for the next scan too, which started after the caller asked.
//!
//! libgit2's own status walk cannot be interrupted, so a scan stops before it starts, between its phases and inside the
//! loops over its entries and over an LFS file's bytes, not in the middle of that walk.

use crate::model::RepositoryStatus;
use crate::process::Decline;
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};

/// The reason a scan that stopped early reports (it is never shown: the caller waits for the next scan).
pub(crate) const SUPERSEDED: &str = "a newer scan of this checkout replaced this one";

/// What a scan answered, in a form every waiter can take a copy of.
#[derive(Clone)]
enum Outcome {
    Status(Box<RepositoryStatus>),
    Declined { reason: String, transient: bool },
}

impl Outcome {
    fn of(result: Result<RepositoryStatus, Decline>) -> Outcome {
        match result {
            Ok(status) => Outcome::Status(Box::new(status)),
            Err(decline) => {
                Outcome::Declined { reason: decline.reason().to_string(), transient: decline.is_transient() }
            }
        }
    }

    fn into_result(self) -> Result<RepositoryStatus, Decline> {
        match self {
            Outcome::Status(status) => Ok(*status),
            Outcome::Declined { reason, transient: true } => Err(Decline::transient(reason)),
            Outcome::Declined { reason, transient: false } => Err(Decline::new(reason)),
        }
    }
}

/// A scan waiting for the running one: its answer, or the scan that replaced it.
#[derive(Default)]
struct Round {
    result: Mutex<Option<Outcome>>,
    forward: Mutex<Option<Arc<Round>>>,
}

#[derive(Default)]
struct SlotState {
    running: bool,
    /// A request arrived while the scan ran: it is out of date.
    newer: bool,
    waiting: Option<Arc<Round>>,
}

#[derive(Default)]
struct Slot {
    state: Mutex<SlotState>,
    changed: Condvar,
}

/// The scans of every checkout of one engine.
#[derive(Default)]
pub(crate) struct ScanGate {
    slots: Mutex<HashMap<String, Arc<Slot>>>,
}

/// Marks the slot as not running when the scan that holds it unwinds (a panic in the scan): without it the slot stayed
/// "running" for good and every later refresh of the checkout waited for a scan that no longer existed.
struct RunningGuard<'a> {
    slot: &'a Slot,
    armed: bool,
}

impl<'a> RunningGuard<'a> {
    fn new(slot: &'a Slot) -> RunningGuard<'a> {
        RunningGuard { slot, armed: true }
    }

    /// The scan came back: the caller clears the state itself, under the lock it takes anyway.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut state = self.slot.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            state.running = false;
            drop(state);
            self.slot.changed.notify_all();
        }
    }
}

/// The caller that runs a waiting round's scan answers the round when that scan panics: every other caller of the round
/// would wait for an answer that nobody is left to give (the round is off `waiting`, so nobody is "next").
struct RoundGuard<'a> {
    slot: &'a Slot,
    round: &'a Round,
    armed: bool,
}

impl Drop for RoundGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut answer = self.round.result.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if answer.is_none() {
                *answer = Some(Outcome::Declined {
                    reason: "an internal error stopped the scan of this checkout".into(),
                    transient: true,
                });
            }
            drop(answer);
            self.slot.changed.notify_all();
        }
    }
}

impl std::fmt::Debug for ScanGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ScanGate")
    }
}

impl ScanGate {
    /// Runs `scan` for the checkout `key`, or waits for the scan that answers this request. `scan` gets `stop`, which
    /// turns true once a newer request exists, and returns [`SUPERSEDED`] as its reason when it stopped for that.
    pub(crate) fn run<F>(&self, key: &str, scan: F) -> Result<RepositoryStatus, Decline>
    where
        F: Fn(&dyn Fn() -> bool) -> Result<RepositoryStatus, Decline>,
    {
        let slot = {
            let mut slots = self.slots.lock().unwrap();
            // The table stays small: a checkout's slot goes when nothing runs or waits.
            // id-lint: a count of slots
            if slots.len() > 64 {
                slots.retain(|_, slot| {
                    let state = slot.state.lock().unwrap();
                    state.running || state.waiting.is_some()
                });
            }
            slots.entry(key.to_string()).or_default().clone()
        };
        let mut state = slot.state.lock().unwrap();
        if state.running {
            let round = state.waiting.get_or_insert_with(Arc::default).clone();
            state.newer = true;
            drop(state);
            return wait_for(&slot, round, &scan);
        }
        state.running = true;
        state.newer = false;
        drop(state);
        // The scan this request started.
        let mut guard = RunningGuard::new(&slot);
        let result = scan(&|| slot.state.lock().unwrap().newer);
        guard.disarm();
        let stopped = matches!(&result, Err(decline) if decline.reason() == SUPERSEDED);
        let mut state = slot.state.lock().unwrap();
        state.running = false;
        let next = state.waiting.clone();
        drop(state);
        slot.changed.notify_all();
        if stopped {
            // The newer request exists (that is why the scan stopped): its scan answers this caller too.
            if let Some(round) = next {
                return wait_for(&slot, round, &scan);
            }
            // No waiting round: the newer request has been served already; scan once more.
            return self.run(key, scan);
        }
        result
    }
}

/// Waits for `round`'s answer, running the round's scan itself when nothing else runs.
fn wait_for<F>(slot: &Arc<Slot>, mut round: Arc<Round>, scan: &F) -> Result<RepositoryStatus, Decline>
where
    F: Fn(&dyn Fn() -> bool) -> Result<RepositoryStatus, Decline>,
{
    loop {
        let mut state = slot.state.lock().unwrap();
        let forwarded = round.forward.lock().unwrap().clone();
        if let Some(next) = forwarded {
            round = next;
            continue;
        }
        let answered = round.result.lock().unwrap().clone();
        if let Some(outcome) = answered {
            return outcome.into_result();
        }
        let is_next = state.waiting.as_ref().is_some_and(|waiting| Arc::ptr_eq(waiting, &round));
        if !state.running && is_next {
            // This caller runs the round's scan for everyone who waits on it.
            state.waiting = None;
            state.running = true;
            state.newer = false;
            drop(state);
            let mut guard = RunningGuard::new(slot);
            let mut answering = RoundGuard { slot, round: &round, armed: true };
            let result = scan(&|| slot.state.lock().unwrap().newer);
            guard.disarm();
            answering.armed = false;
            let stopped = matches!(&result, Err(decline) if decline.reason() == SUPERSEDED);
            let mut state = slot.state.lock().unwrap();
            state.running = false;
            if stopped {
                // A newer round exists: every caller of this round follows it.
                if let Some(next) = state.waiting.clone() {
                    *round.forward.lock().unwrap() = Some(next);
                } else {
                    // Cannot happen (`newer` is set together with a waiting round); scan again for them.
                    state.waiting = Some(round.clone());
                }
            } else {
                *round.result.lock().unwrap() = Some(Outcome::of(result));
            }
            drop(state);
            slot.changed.notify_all();
            continue;
        }
        // Wait for the running scan to end or for this round to be answered.
        let _unused = slot.changed.wait_timeout(state, std::time::Duration::from_millis(200)).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn status(head: &str) -> RepositoryStatus {
        RepositoryStatus { head: Some(head.into()), ..Default::default() }
    }

    #[test]
    fn requests_that_arrive_during_a_scan_share_the_next_one() {
        let gate = Arc::new(ScanGate::default());
        let scans = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(AtomicUsize::new(0));
        let arrived = Arc::new(AtomicUsize::new(0));
        let run = |gate: Arc<ScanGate>, scans: Arc<AtomicUsize>, release: Arc<AtomicUsize>| {
            let arrived = arrived.clone();
            std::thread::spawn(move || {
                arrived.fetch_add(1, Ordering::SeqCst);
                gate.run("checkout", |stop| {
                    let n = scans.fetch_add(1, Ordering::SeqCst) + 1;
                    // The first scan waits until the test lets it go, and stops early if it is superseded.
                    if n == 1 {
                        while release.load(Ordering::SeqCst) == 0 {
                            if stop() {
                                // It stops once the three others have joined the waiting round (they may still be on
                                // their way to the gate when the first of them has flagged this scan).
                                while arrived.load(Ordering::SeqCst) < 4 {
                                    std::thread::sleep(std::time::Duration::from_millis(5));
                                }
                                std::thread::sleep(std::time::Duration::from_millis(300));
                                return Err(Decline::new(SUPERSEDED));
                            }
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                    }
                    Ok(status(&format!("scan{n}")))
                })
            })
        };
        let first = run(gate.clone(), scans.clone(), release.clone());
        while scans.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let others: Vec<_> = (0..3).map(|_| run(gate.clone(), scans.clone(), release.clone())).collect();
        let heads: Vec<_> = std::iter::once(first)
            .chain(others)
            .map(|thread| thread.join().unwrap().expect("a status").head.unwrap())
            .collect();
        // The first scan was superseded and stopped; its caller and the three others got the second scan.
        assert_eq!(heads, ["scan2", "scan2", "scan2", "scan2"]);
        assert_eq!(scans.load(Ordering::SeqCst), 2, "one scan for the first, one shared by everyone who waited");
    }

    /// G2 recheck N9: a scan that panics must not leave the checkout marked as running.
    #[test]
    fn a_scan_that_panics_does_not_block_the_next_refresh() {
        let gate = Arc::new(ScanGate::default());
        let first = {
            let gate = gate.clone();
            std::thread::spawn(move || gate.run("checkout", |_| panic!("a scan that fails")))
        };
        assert!(first.join().is_err(), "the panic reaches the caller");
        let (sender, receiver) = std::sync::mpsc::channel();
        let second = {
            let gate = gate.clone();
            std::thread::spawn(move || {
                let _ = sender.send(gate.run("checkout", |_| Ok(status("after"))));
            })
        };
        let answered = receiver.recv_timeout(std::time::Duration::from_secs(20));
        assert_eq!(answered.expect("the next refresh was never served").unwrap().head.unwrap(), "after");
        second.join().unwrap();
    }

    /// L1 of the review of the guards: the caller that runs a waiting round's scan panics; the other callers of that round
    /// waited for ever. They get an answer (a refusal, to be tried again) now.
    #[test]
    fn a_waiting_round_whose_scan_panics_answers_the_others() {
        let gate = Arc::new(ScanGate::default());
        let scans = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(AtomicUsize::new(0));
        let (sender, receiver) = std::sync::mpsc::channel();
        let spawn = |gate: Arc<ScanGate>,
                     scans: Arc<AtomicUsize>,
                     release: Arc<AtomicUsize>,
                     sender: std::sync::mpsc::Sender<&'static str>| {
            std::thread::spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    gate.run("checkout", |_| {
                        let n = scans.fetch_add(1, Ordering::SeqCst) + 1;
                        if n == 1 {
                            while release.load(Ordering::SeqCst) == 0 {
                                std::thread::sleep(std::time::Duration::from_millis(5));
                            }
                            return Ok(status("first"));
                        }
                        panic!("the scan of the waiting round fails");
                    })
                }));
                let _ = sender.send(match outcome {
                    Err(_) => "panicked",
                    Ok(Ok(_)) => "status",
                    Ok(Err(_)) => "refused",
                });
            })
        };
        let first = spawn(gate.clone(), scans.clone(), release.clone(), sender.clone());
        while scans.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let waiting: Vec<_> =
            (0..2).map(|_| spawn(gate.clone(), scans.clone(), release.clone(), sender.clone())).collect();
        // both have joined the waiting round before the first scan ends
        std::thread::sleep(std::time::Duration::from_millis(500));
        release.store(1, Ordering::SeqCst);
        let mut answers = Vec::new();
        for _ in 0..3 {
            answers
                .push(receiver.recv_timeout(std::time::Duration::from_secs(20)).expect("a caller was never answered"));
        }
        answers.sort();
        assert_eq!(answers, ["panicked", "refused", "status"]);
        first.join().unwrap();
        for thread in waiting {
            thread.join().unwrap();
        }
    }

    #[test]
    fn a_scan_that_finishes_answers_its_own_caller_and_the_next_request_scans_again() {
        let gate = ScanGate::default();
        let scans = AtomicUsize::new(0);
        for expected in 1..=2 {
            let got = gate
                .run("checkout", |_| Ok(status(&format!("scan{}", scans.fetch_add(1, Ordering::SeqCst) + 1))))
                .unwrap();
            assert_eq!(got.head.unwrap(), format!("scan{expected}"));
        }
    }
}
