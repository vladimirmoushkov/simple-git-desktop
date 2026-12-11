//! Port of `Settings/SignInWatch.cs`.
//!
//! For a remote command that can open a credential prompt (a browser sign-in, a passphrase, a security-key touch):
//! when it has not finished after `DELAY`, the operation text becomes "Waiting for sign-in…" so the user knows the
//! window is not stuck, and Cancel stays available (the prompt belongs to Git's helper process, which Cancel stops).
//! It cannot know whether a prompt is really open, so it says what is likely; dropping it (the transfer started)
//! stops the hint. Use: `let _watch = SignInWatch::start(&handle, clock, may_prompt, None);`
//!
//! Deviation: C# checks `operation.State == Running` on the timer thread; the handle cannot read the state, so the
//! hint is skipped once the operation's token is cancelled, and the tracker ignores a report for an operation that
//! no longer runs.

use std::sync::Arc;
use std::time::Duration;

use crate::operations::OperationHandle;
use crate::threading::{Clock, TimerHandle};

/// Text for a dialog that mirrors the operation's progress. Called on a timer thread.
pub type Mirror = Arc<dyn Fn(&str) + Send + Sync>;

pub struct SignInWatch {
    timer: Option<TimerHandle>,
}

impl SignInWatch {
    pub const DELAY: Duration = Duration::from_secs(2);
    pub const TEXT: &'static str = "Waiting for sign-in…";

    /// `mirror` also receives the text (a dialog that shows the operation's progress).
    pub fn start(handle: &OperationHandle, clock: &dyn Clock, may_prompt: bool, mirror: Option<Mirror>) -> SignInWatch {
        if !may_prompt {
            return SignInWatch { timer: None };
        }
        let handle = handle.clone();
        let timer = clock.timer(
            Self::DELAY,
            Box::new(move || {
                if handle.is_cancelled() {
                    return;
                }
                handle.report(Some(Self::TEXT), None);
                if let Some(mirror) = mirror {
                    mirror(Self::TEXT);
                }
            }),
        );
        SignInWatch { timer: Some(timer) }
    }

    /// Stops the hint now (the transfer started), without waiting for the drop. C#: `Dispose`.
    pub fn stop(&self) {
        if let Some(timer) = &self.timer {
            timer.cancel();
        }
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
    fn a_transfer_that_does_not_start_says_it_waits_for_sign_in(cx: &mut TestAppContext) {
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
