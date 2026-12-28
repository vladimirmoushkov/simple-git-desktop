//! Port of `Operations/GitOperationProgress.cs`. The sign-in hint is `settings::SignInWatch` (`Settings/SignInWatch.cs`).
//!
//! Shows Core's `Progress` for a long Git operation in the status row: Git's phase and percent while data moves
//! ("Fetching origin · Receiving objects" 45%), "Waiting for the server…" when a transfer that may prompt has not started
//! after 2 s (`SignInWatch`), and "Finishing…" without Cancel once Core says the operation must run to completion. For
//! a local write that never offered Cancel (switch, merge, new worktree) the operation keeps its own text and only
//! Git's phase is added ("Switching to main · Updating files" 45%). Reports arrive on Git's reader threads; the
//! `OperationHandle` coalesces them per frame. Pass `report` as the `progress` argument of Core's functions
//! (`&|p| progress.report(p)`); drop it when the operation ends.
//!
//! Deviation: `transfer` (C#: `operation.Options.CanCancel`) is an argument, because the handle does not carry the options.

use std::sync::atomic::{AtomicBool, Ordering};

use sgd_core::Progress;

use super::OperationHandle;
use crate::settings::{Mirror, SignInWatch};
use crate::threading::Clock;

/// C#: `GitOperationProgress`.
pub struct GitOperationProgress {
    operation: OperationHandle,
    subject: String,
    sign_in: SignInWatch,
    mirror: Option<Mirror>,
    transfer: bool,
    /// The subject already says that large files are downloaded: only the amount follows it.
    of_large_files: bool,
    finishing: AtomicBool,
    transferring: AtomicBool,
    /// The row says that the signing program is waited for.
    signing: AtomicBool,
    /// It says how far the contents of large files are.
    storing: AtomicBool,
    /// It says how far large files have come from a server.
    downloading: AtomicBool,
}

impl GitOperationProgress {
    pub const WAITING_TEXT: &'static str = "Waiting for another Git operation on this repository…";
    pub const FINISHING_TEXT: &'static str = "Finishing…";

    /// `operation`: the tracked operation. `subject`: what runs, without an ellipsis ("Fetching", "Pushing main").
    /// `transfer`: the operation offers Cancel (a network transfer). `may_prompt`: the transport can open a
    /// credential prompt (`AuthenticationRules::may_prompt`). `mirror`: also receives each text. `clock` times the
    /// sign-in hint (C#: the shell's `TimeProvider`).
    pub fn new(
        clock: &dyn Clock,
        operation: OperationHandle,
        subject: &str,
        transfer: bool,
        may_prompt: bool,
        mirror: Option<Mirror>,
    ) -> Self {
        let sign_in = SignInWatch::start(&operation, clock, may_prompt && transfer, mirror.clone());
        Self {
            operation,
            subject: subject.trim_end_matches(['…', '.', ' ']).to_string(),
            sign_in,
            mirror,
            transfer,
            of_large_files: false,
            finishing: AtomicBool::new(false),
            transferring: AtomicBool::new(false),
            signing: AtomicBool::new(false),
            storing: AtomicBool::new(false),
            downloading: AtomicBool::new(false),
        }
    }

    /// For "Download LFS files": "Downloading LFS files · 8 of 15 MB", without the phase saying it a second time.
    pub fn of_large_files(mut self) -> Self {
        self.of_large_files = true;
        self
    }

    /// The phase in which the working files are written.
    const FILES: &str = "Updating files";

    /// The operation has entered a phase that must finish (Cancel withdrawn).
    pub fn is_finishing(&self) -> bool {
        self.finishing.load(Ordering::SeqCst)
    }

    pub fn report(&self, value: Progress) {
        self.operation.downloading(value.phase == Progress::LARGE_FILES);
        if value.phase == Progress::SIGNING {
            // Cancel is there while the program is waited for, also in an operation that has none otherwise
            let text = format!("{}…", Progress::SIGNING);
            self.finishing.store(false, Ordering::SeqCst);
            self.signing.store(true, Ordering::SeqCst);
            self.operation.wait_for_program(&text);
            return self.mirror(&text);
        }
        let signed = self.signing.swap(false, Ordering::SeqCst);
        let stored = self.storing.swap(value.phase == Progress::STORING_LARGE_FILES, Ordering::SeqCst);
        // The downloads are over and the files are written now: Cancel ends here
        let downloaded = self.downloading.swap(value.phase == Progress::LARGE_FILES, Ordering::SeqCst)
            && value.phase == Progress::FINISHING
            && !value.can_cancel;
        if downloaded {
            self.finishing.store(true, Ordering::SeqCst);
            self.sign_in.stop();
            self.operation.enter_finishing(Some(Self::FINISHING_TEXT));
            self.operation.clear_progress();
            return self.mirror(Self::FINISHING_TEXT);
        }
        if !value.can_cancel && !self.finishing.swap(true, Ordering::SeqCst) {
            self.sign_in.stop();
            if self.transfer {
                self.operation.enter_finishing(Some(Self::FINISHING_TEXT));
                self.mirror(Self::FINISHING_TEXT);
            } else {
                self.operation.enter_finishing((signed || stored).then(|| format!("{}…", self.subject)).as_deref());
                if stored {
                    self.operation.clear_progress();
                }
            }
        }
        // Large files come from the server, or files are written by an engine that can stop: Cancel is there, also where
        // the operation had none
        if value.can_cancel && (value.phase == Self::FILES || is_of_large_files(&value.phase)) {
            self.finishing.store(false, Ordering::SeqCst);
            self.operation.offer_cancel();
        }
        let text = match value.phase.as_str() {
            Progress::WAITING => Some(Self::WAITING_TEXT.to_string()),
            // Keep the operation's own text; the sign-in hint replaces it if nothing arrives.
            Progress::CONNECTING => return,
            // the signing program has ended and the operation goes on
            Progress::FINISHING if value.can_cancel && signed => Some(format!("{}…", self.subject)),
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
        if self.of_large_files && value.phase == Progress::LARGE_FILES {
            match value.detail.as_deref() {
                Some(size) => format!("{} · {size}", self.subject),
                None => self.subject.clone(),
            }
        } else if is_of_large_files(&value.phase) {
            // "12 of 80 MB"
            let size = value.detail.as_deref().map(|size| format!(", {size}")).unwrap_or_default();
            format!("{} · {phase}{size}", self.subject)
        } else if self.is_finishing() && self.transfer && !value.is_remote {
            format!("Finishing · {phase}")
        } else {
            format!("{} · {phase}", self.subject)
        }
    }
}

/// Contents of Git LFS come from a server, go into the store or go to a server, before anything is changed.
fn is_of_large_files(phase: &str) -> bool {
    // (an upload's phase goes on with " to <host>" where only the repository names that server)
    matches!(phase, Progress::LARGE_FILES | Progress::STORING_LARGE_FILES)
        || phase.starts_with(Progress::UPLOADING_LARGE_FILES)
}
