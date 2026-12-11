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
    _timer: Option<TimerHandle>,
}

impl SignInWatch {
    pub const DELAY: Duration = Duration::from_secs(2);
    pub const TEXT: &'static str = "Waiting for sign-in…";

    /// `mirror` also receives the text (a dialog that shows the operation's progress).
    pub fn start(handle: &OperationHandle, clock: &dyn Clock, may_prompt: bool, mirror: Option<Mirror>) -> SignInWatch {
        if !may_prompt {
            return SignInWatch { _timer: None };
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
        SignInWatch { _timer: Some(timer) }
    }
}
