//! The clock the settings store and the draft store read, so tests can fix and advance time. C#: `TimeProvider`
//! (`GetUtcNow`, `CreateTimer`) and the tests' `ManualTime`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeZone, Utc};

/// A one-shot timer in flight. Dropping the handle cancels it (C#: `ITimer.Dispose`).
pub struct TimerHandle {
    cancelled: Arc<AtomicBool>,
    waker: Option<thread::Thread>,
}

impl TimerHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(waker) = &self.waker {
            waker.unpark();
        }
    }
}

impl Drop for TimerHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Time as the stores see it.
pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;

    /// Runs `action` once after `delay`, on a thread of the clock's choosing, unless the handle is dropped first.
    fn timer(&self, delay: Duration, action: Box<dyn FnOnce() + Send>) -> TimerHandle;
}

/// The real clock. Each timer waits on a thread of its own, which exits at once when the timer is cancelled, so
/// retriggering a debounce on every keystroke leaves one waiting thread at a time.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }

    fn timer(&self, delay: Duration, action: Box<dyn FnOnce() + Send>) -> TimerHandle {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let deadline = Instant::now() + delay;
        let thread = thread::Builder::new().name("sgd-timer".into()).spawn(move || {
            loop {
                if flag.load(Ordering::SeqCst) {
                    return;
                }
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                thread::park_timeout(deadline - now);
            }
            if !flag.load(Ordering::SeqCst) {
                action();
            }
        });
        TimerHandle { cancelled, waker: thread.ok().map(|handle| handle.thread().clone()) }
    }
}

/// A clock that only moves when `advance` is called; timers fire inside `advance`, on the caller's thread.
/// For tests (C#: `ManualTime`). Starts at 2026-12-05 12:00:00 UTC, as the C# one does.
pub struct ManualClock {
    state: Mutex<ManualState>,
}

/// A timer that has not fired: its cancel flag, when it is due and what it does.
type ManualTimer = (Arc<AtomicBool>, Duration, Option<Box<dyn FnOnce() + Send>>);

struct ManualState {
    elapsed: Duration,
    timers: Vec<ManualTimer>,
}

impl ManualClock {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { state: Mutex::new(ManualState { elapsed: Duration::ZERO, timers: Vec::new() }) })
    }

    pub fn advance(&self, by: Duration) {
        let due = {
            let mut state = self.state.lock().unwrap();
            state.elapsed += by;
            let now = state.elapsed;
            let mut due = Vec::new();
            for (cancelled, at, action) in state.timers.iter_mut() {
                if !cancelled.load(Ordering::SeqCst) && *at <= now {
                    cancelled.store(true, Ordering::SeqCst);
                    due.extend(action.take());
                }
            }
            state.timers.retain(|(cancelled, _, _)| !cancelled.load(Ordering::SeqCst));
            due
        };
        for action in due {
            action();
        }
    }
}

impl Clock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        let elapsed = self.state.lock().unwrap().elapsed;
        Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap() + elapsed
    }

    fn timer(&self, delay: Duration, action: Box<dyn FnOnce() + Send>) -> TimerHandle {
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut state = self.state.lock().unwrap();
        let due = state.elapsed + delay;
        state.timers.push((cancelled.clone(), due, Some(action)));
        TimerHandle { cancelled, waker: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn a_manual_timer_fires_once_when_due_and_not_after_cancel() {
        let clock = ManualClock::new();
        let fired = Arc::new(AtomicUsize::new(0));
        let counter = fired.clone();
        let _timer = clock.timer(
            Duration::from_millis(400),
            Box::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let counter = fired.clone();
        let cancelled = clock.timer(
            Duration::from_millis(100),
            Box::new(move || {
                counter.fetch_add(10, Ordering::SeqCst);
            }),
        );
        drop(cancelled);
        clock.advance(Duration::from_millis(399));
        assert_eq!(fired.load(Ordering::SeqCst), 0);
        clock.advance(Duration::from_millis(1));
        clock.advance(Duration::from_millis(1000));
        assert_eq!(fired.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_system_timer_fires_and_a_dropped_one_does_not() {
        let fired = Arc::new(AtomicUsize::new(0));
        let counter = fired.clone();
        let _kept = SystemClock.timer(
            Duration::from_millis(20),
            Box::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let counter = fired.clone();
        drop(SystemClock.timer(
            Duration::from_millis(20),
            Box::new(move || {
                counter.fetch_add(10, Ordering::SeqCst);
            }),
        ));
        let deadline = Instant::now() + Duration::from_secs(10);
        while fired.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(100));
        assert_eq!(fired.load(Ordering::SeqCst), 1);
    }
}
