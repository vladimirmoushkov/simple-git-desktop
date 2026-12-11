//! Port of `Operations/GitOperationProgress.cs` and `Settings/SignInWatch.cs`.
//!
//! Shows Core's `Progress` for a long Git operation in the status row: Git's phase and percent while data moves
//! ("Fetching origin · Receiving objects" 45%), "Waiting for sign-in…" when a transfer that may prompt has not started
//! after 2 s (`SignInWatch`), and "Finishing…" without Cancel once Core says the operation must run to completion. For
//! a local write that never offered Cancel (switch, merge, new worktree) the operation keeps its own text and only
//! Git's phase is added ("Switching to main · Updating files" 45%). Reports arrive on Git's reader threads; the
//! `OperationHandle` coalesces them per frame. Pass `report` as the `progress` argument of Core's functions
//! (`&|p| progress.report(p)`); drop it when the operation ends.
//!
//! Deviation: the sign-in hint waits on a thread of its own with the real clock (C# takes the shell's `TimeProvider`),
//! and `transfer` (C#: `operation.Options.CanCancel`) is an argument, because the handle does not carry the options.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use sgd_core::Progress;

use super::OperationHandle;
use crate::threading::Signal;

/// The sign-in hint's delay.
pub const SIGN_IN_DELAY: Duration = Duration::from_secs(2);

static SIGN_IN_DELAY_MS: AtomicU64 = AtomicU64::new(SIGN_IN_DELAY.as_millis() as u64);

/// Changes the sign-in hint's delay for the whole process. For tests: the hint waits on the real clock, so on a loaded
/// machine a write that takes more than 2 s makes it post from its own thread into a test's deterministic scheduler,
/// which panics. C# gives the watch the shell's `TimeProvider`, which a test controls.
pub fn set_sign_in_delay(delay: Duration) {
    SIGN_IN_DELAY_MS.store(delay.as_millis() as u64, Ordering::Relaxed);
}
/// C#: `SignInWatch.Text`.
pub const SIGN_IN_TEXT: &str = "Waiting for sign-in…";

/// Text mirrored to a second place (the clone dialog). Called on any thread.
pub type Mirror = Arc<dyn Fn(&str) + Send + Sync>;

/// For a remote command that can open a credential prompt (a browser sign-in, a passphrase, a security-key touch):
/// when it has not finished after `SIGN_IN_DELAY`, the operation text becomes "Waiting for sign-in…" so the user knows
/// the window is not stuck, and Cancel stays available. It cannot know whether a prompt is really open, so it says
/// what is likely; dropping it (the transfer started) stops the hint. C#: `SignInWatch`.
pub struct SignInWatch {
    stop: Option<Arc<Signal>>,
}

impl SignInWatch {
    /// `may_prompt` false: a watch that does nothing.
    pub fn start(operation: &OperationHandle, may_prompt: bool, mirror: Option<Mirror>) -> Self {
        if !may_prompt {
            return Self { stop: None };
        }
        let stop = Arc::new(Signal::new());
        let (signal, operation) = (stop.clone(), operation.clone());
        let spawned = std::thread::Builder::new().name("sgd-sign-in".into()).spawn(move || {
            if signal.wait_timeout(Duration::from_millis(SIGN_IN_DELAY_MS.load(Ordering::Relaxed)))
                || operation.is_cancelled()
            {
                return;
            }
            operation.report(Some(SIGN_IN_TEXT), None);
            if let Some(mirror) = mirror {
                mirror(SIGN_IN_TEXT);
            }
        });
        Self { stop: spawned.ok().map(|_| stop) }
    }

    /// Stops the hint.
    pub fn stop(&self) {
        if let Some(stop) = &self.stop {
            stop.set();
        }
    }
}

impl Drop for SignInWatch {
    fn drop(&mut self) {
        self.stop();
    }
}

/// C#: `GitOperationProgress`.
pub struct GitOperationProgress {
    operation: OperationHandle,
    subject: String,
    sign_in: SignInWatch,
    mirror: Option<Mirror>,
    transfer: bool,
    finishing: AtomicBool,
    transferring: AtomicBool,
}

impl GitOperationProgress {
    pub const WAITING_TEXT: &'static str = "Waiting for another Git operation on this repository…";
    pub const FINISHING_TEXT: &'static str = "Finishing…";

    /// `operation`: the tracked operation. `subject`: what runs, without an ellipsis ("Fetching", "Pushing main").
    /// `transfer`: the operation offers Cancel (a network transfer). `may_prompt`: the transport can open a
    /// credential prompt (`AuthenticationRules::may_prompt`). `mirror`: also receives each text.
    pub fn new(
        operation: OperationHandle,
        subject: &str,
        transfer: bool,
        may_prompt: bool,
        mirror: Option<Mirror>,
    ) -> Self {
        let sign_in = SignInWatch::start(&operation, may_prompt && transfer, mirror.clone());
        Self {
            operation,
            subject: subject.trim_end_matches(['…', '.', ' ']).to_string(),
            sign_in,
            mirror,
            transfer,
            finishing: AtomicBool::new(false),
            transferring: AtomicBool::new(false),
        }
    }

    /// The operation has entered a phase that must finish (Cancel withdrawn).
    pub fn is_finishing(&self) -> bool {
        self.finishing.load(Ordering::SeqCst)
    }

    pub fn report(&self, value: Progress) {
        if !value.can_cancel && !self.finishing.swap(true, Ordering::SeqCst) {
            self.sign_in.stop();
            if self.transfer {
                self.operation.enter_finishing(Some(Self::FINISHING_TEXT));
                self.mirror(Self::FINISHING_TEXT);
            } else {
                self.operation.enter_finishing(None);
            }
        }
        let text = match value.phase.as_str() {
            Progress::WAITING => Some(Self::WAITING_TEXT.to_string()),
            // Keep the operation's own text; the sign-in hint replaces it if nothing arrives.
            Progress::CONNECTING => return,
            Progress::FINISHING => (self.is_finishing() && self.transfer).then(|| Self::FINISHING_TEXT.to_string()),
            _ => {
                if !self.transferring.swap(true, Ordering::SeqCst) {
                    self.sign_in.stop();
                }
                Some(self.describe(&value))
            }
        };
        let Some(text) = text else { return };
        match value.percent {
            Some(percent) => self.operation.report(Some(&text), Some(percent as f64 / 100.0)),
            None => {
                self.operation.report(Some(&text), None);
                self.operation.clear_progress();
            }
        }
        match value.percent {
            Some(percent) => self.mirror(&format!("{text} {percent}%")),
            None => self.mirror(&text),
        }
    }

    fn mirror(&self, text: &str) {
        if let Some(mirror) = &self.mirror {
            mirror(text);
        }
    }

    /// "Pushing main · Writing objects" or "Fetching · Remote: counting objects".
    pub fn describe(&self, value: &Progress) -> String {
        // Core names remote phases "remote: Counting objects".
        let phase = if value.is_remote {
            let bare = value.phase.strip_prefix("remote: ").unwrap_or(&value.phase);
            let mut chars = bare.chars();
            let lowered = match chars.next() {
                Some(first) => first.to_lowercase().chain(chars).collect::<String>(),
                None => String::new(),
            };
            format!("Remote: {lowered}")
        } else {
            value.phase.clone()
        };
        if self.is_finishing() && self.transfer && !value.is_remote {
            format!("Finishing · {phase}")
        } else {
            format!("{} · {phase}", self.subject)
        }
    }
}
