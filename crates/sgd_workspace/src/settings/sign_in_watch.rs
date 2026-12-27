//! Port of `Settings/SignInWatch.cs`.
//!
//! For a remote command that can open a credential prompt (a browser sign-in, a passphrase, a security-key touch):
//! when it has not finished after `DELAY`, the operation text becomes "Waiting for the server…" so the user knows the
//! window is not stuck (C# says "Waiting for sign-in…"; the app's own questions are dialogs, so while the text shows,
//! the app has asked nothing), and Cancel stays available (the prompt belongs to Git's helper process, which Cancel stops).
//! It cannot know whether a prompt is really open, so it says what is likely; dropping it (the transfer started)
//! stops the hint. One thing it does know: while a security key waits for a touch, the text says so. Use: `let _watch = SignInWatch::start(&handle, clock, may_prompt, None);`
//!
//! Deviation: C# checks `operation.State == Running` on the timer thread; the handle cannot read the state, so the
//! hint is skipped once the operation's token is cancelled, and the tracker ignores a report for an operation that
//! no longer runs.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sgd_core::Cancel;

use crate::operations::OperationHandle;
use crate::threading::{Clock, TimerHandle};

/// Text for a dialog that mirrors the operation's progress. Called on a timer thread.
pub type Mirror = Arc<dyn Fn(&str) + Send + Sync>;

pub struct SignInWatch {
    timer: Option<TimerHandle>,
    operation: Cancel,
}

impl SignInWatch {
    pub const DELAY: Duration = Duration::from_secs(2);
    pub const TEXT: &'static str = "Waiting for the server…";
    pub const TOUCH_TEXT: &'static str = "Touch your security key to continue.";

    /// `mirror` also receives the text (a dialog that shows the operation's progress).
    pub fn start(handle: &OperationHandle, clock: &dyn Clock, may_prompt: bool, mirror: Option<Mirror>) -> SignInWatch {
        let operation = handle.cancel().clone();
        // While a key waits for its touch the row says that, also when the delay of the hint ends meanwhile.
        let waiting = Arc::new(AtomicBool::new(false));
        let touched = (handle.clone(), mirror.clone(), waiting.clone());
        operation.on_touch(Some(Arc::new(move |waits| {
            let (handle, mirror, waiting) = &touched;
            waiting.store(waits, Ordering::SeqCst);
            if handle.is_cancelled() {
                return;
            }
            let text = if waits { Self::TOUCH_TEXT } else { Self::TEXT };
            handle.report(Some(text), None);
            if let Some(mirror) = mirror {
                mirror(text);
            }
        })));
        if !may_prompt {
            return SignInWatch { timer: None, operation };
        }
        let handle = handle.clone();
        let timer = clock.timer(
            Self::DELAY,
            Box::new(move || {
                if handle.is_cancelled() || waiting.load(Ordering::SeqCst) {
                    return;
                }
                handle.report(Some(Self::TEXT), None);
                if let Some(mirror) = mirror {
                    mirror(Self::TEXT);
                }
            }),
        );
        SignInWatch { timer: Some(timer), operation }
    }

    /// Stops the hint now (the transfer started), without waiting for the drop. C#: `Dispose`.
    pub fn stop(&self) {
        self.operation.on_touch(None);
        if let Some(timer) = &self.timer {
            timer.cancel();
        }
    }
}

impl Drop for SignInWatch {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The sign-in parts of `GitOperationProgressTests` (`A_transfer_that_does_not_start_says_it_waits_for_sign_in` and
/// the checks that data moving, a local write or a dropped watch say nothing). `GitOperationProgress` itself, the
/// rest of that C# file, is a header type and is not ported here.
#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use gpui::{AppContext as _, Entity, TestAppContext};

    use super::*;
    use crate::operations::{OperationOptions, OperationTracker};
    use crate::threading::ManualClock;

    fn start(
        tracker: &Entity<OperationTracker>,
        options: OperationOptions,
        cx: &mut TestAppContext,
    ) -> OperationHandle {
        tracker.update(cx, |tracker, cx| tracker.start("Pushing main…", options, cx)).expect("start")
    }

    fn text(tracker: &Entity<OperationTracker>, handle: &OperationHandle, cx: &mut TestAppContext) -> String {
        tracker.read_with(cx, |tracker, _| tracker.get(handle.id()).expect("running").text().to_string())
    }

    #[gpui::test]
    fn a_transfer_that_does_not_start_says_it_waits_for_the_server(cx: &mut TestAppContext) {
        let clock = ManualClock::new();
        let tracker = cx.new(OperationTracker::new);
        let handle = start(&tracker, OperationOptions::WRITE, cx);
        let mirrored = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = mirrored.clone();
        let _watch = SignInWatch::start(
            &handle,
            clock.as_ref(),
            true,
            Some(Arc::new(move |text| sink.lock().unwrap().push(text.to_string()))),
        );
        clock.advance(SignInWatch::DELAY - Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(text(&tracker, &handle, cx), "Pushing main…");
        clock.advance(Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(text(&tracker, &handle, cx), SignInWatch::TEXT);
        assert_eq!(*mirrored.lock().unwrap(), [SignInWatch::TEXT]);
        // Cancel stays available: it stops the prompt's helper.
        assert!(tracker.read_with(cx, |tracker, _| tracker.get(handle.id()).unwrap().can_cancel()));
    }

    #[gpui::test]
    fn a_security_key_that_waits_is_named_until_it_was_touched(cx: &mut TestAppContext) {
        let clock = ManualClock::new();
        let tracker = cx.new(OperationTracker::new);
        let handle = start(&tracker, OperationOptions::WRITE, cx);
        let watch = SignInWatch::start(&handle, clock.as_ref(), false, None);
        let say = |waits, cx: &mut TestAppContext| {
            handle.cancel().waits_for_touch(waits);
            cx.run_until_parked();
            text(&tracker, &handle, cx)
        };
        assert_eq!(say(true, cx), "Touch your security key to continue.");
        assert_eq!(say(false, cx), SignInWatch::TEXT);
        // the transfer started: the row is the transfer's
        watch.stop();
        assert_eq!(say(true, cx), SignInWatch::TEXT);
    }

    /// ssh asks for the touch at once, so mostly before the delay of the hint has ended; also after it.
    #[gpui::test]
    fn the_hint_does_not_take_the_place_of_the_touch_a_key_waits_for(cx: &mut TestAppContext) {
        for before_the_delay in [true, false] {
            let clock = ManualClock::new();
            let tracker = cx.new(OperationTracker::new);
            let handle = start(&tracker, OperationOptions::WRITE, cx);
            let mirrored = Arc::new(Mutex::new(Vec::<String>::new()));
            let sink = mirrored.clone();
            let mirror: Mirror = Arc::new(move |text: &str| sink.lock().unwrap().push(text.to_string()));
            let _watch = SignInWatch::start(&handle, clock.as_ref(), true, Some(mirror));
            if before_the_delay {
                handle.cancel().waits_for_touch(true);
                clock.advance(SignInWatch::DELAY);
            } else {
                clock.advance(SignInWatch::DELAY);
                handle.cancel().waits_for_touch(true);
            }
            cx.run_until_parked();
            assert_eq!(text(&tracker, &handle, cx), SignInWatch::TOUCH_TEXT, "before the delay: {before_the_delay}");
            assert_eq!(mirrored.lock().unwrap().last().map(String::as_str), Some(SignInWatch::TOUCH_TEXT));
        }
    }

    #[gpui::test]
    fn data_moving_a_local_write_or_a_dropped_watch_say_nothing(cx: &mut TestAppContext) {
        let clock = ManualClock::new();
        let tracker = cx.new(OperationTracker::new);

        // A local write that cannot prompt.
        let local = start(&tracker, OperationOptions::UNCANCELLABLE_WRITE, cx);
        let silent = SignInWatch::start(&local, clock.as_ref(), false, None);
        clock.advance(SignInWatch::DELAY);
        cx.run_until_parked();
        assert_eq!(text(&tracker, &local, cx), "Pushing main…");
        drop(silent);
        tracker.update(cx, |tracker, cx| tracker.cancelled(local.id(), cx));

        // The transfer started: the caller drops the watch before the delay.
        let transfer = start(&tracker, OperationOptions::WRITE, cx);
        let watch = SignInWatch::start(&transfer, clock.as_ref(), true, None);
        drop(watch);
        clock.advance(SignInWatch::DELAY);
        cx.run_until_parked();
        assert_eq!(text(&tracker, &transfer, cx), "Pushing main…");
        tracker.update(cx, |tracker, cx| tracker.cancelled(transfer.id(), cx));

        // Cancelled before the delay: no hint either.
        let cancelled = start(&tracker, OperationOptions::WRITE, cx);
        let _watch = SignInWatch::start(&cancelled, clock.as_ref(), true, None);
        cancelled.cancel().cancel();
        clock.advance(SignInWatch::DELAY);
        cx.run_until_parked();
        assert_ne!(text(&tracker, &cancelled, cx), SignInWatch::TEXT);
    }
}
