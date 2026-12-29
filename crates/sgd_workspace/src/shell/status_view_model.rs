//! Port of `Shell/StatusViewModel.cs`: the status row's mode (idle, busy, error) and its texts, from the operation
//! tracker and the open checkout.
//!
//! The row is recomputed when the tracker or the workspace changes and notifies only when something it shows changed,
//! so a refresh that finds nothing new (an operation that starts and ends within `PROGRESS_DELAY`) draws no frame.
//!
//! Deviation: the commands it exposes in C# (`Cancel`, `Details`, `Dismiss`, `OpenFolder`, `OpenTerminal`) are looked up
//! in the registry by the view. "Back to the superproject" is `show_back` and `back_text`; the view runs the
//! `submodules.back` command.

use gpui::{Context, Entity, SharedString};
use sgd_core::{CHERRY_PICK_IN_PROGRESS, MERGE_IN_PROGRESS};

use crate::header::operation_line;

use crate::operations::{NoticeAction, Operation, OperationTracker};
use crate::workflow::{WorkspaceController, unread_notice, unread_short};

/// C#: `StatusMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusMode {
    #[default]
    Idle,
    Busy,
    Error,
}

/// Everything the row shows (compared to decide whether to notify).
#[derive(Debug, Clone, PartialEq, Default)]
struct Shown {
    mode: StatusMode,
    idle_text: SharedString,
    has_notice: bool,
    /// The idle text in fewer words, where there is such a sentence.
    idle_short: Option<SharedString>,
    busy_text: SharedString,
    progress: Option<f64>,
    can_cancel: bool,
    error_text: SharedString,
    error_tooltip: SharedString,
    error_is_quiet: bool,
    notice_labels: Vec<(SharedString, Option<SharedString>)>,
    error_label: Option<SharedString>,
    show_back: bool,
    back_text: SharedString,
}

/// C#: `StatusViewModel`.
pub struct StatusViewModel {
    tracker: Entity<OperationTracker>,
    workspace: Entity<WorkspaceController>,
    shown: Shown,
    notice_actions: Vec<NoticeAction>,
    error_action: Option<NoticeAction>,
    _subscriptions: Vec<gpui::Subscription>,
}

impl StatusViewModel {
    pub fn new(
        tracker: Entity<OperationTracker>,
        workspace: Entity<WorkspaceController>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe(&tracker, |this, _, cx| this.update(cx)),
            cx.observe(&workspace, |this, _, cx| this.update(cx)),
        ];
        let mut this = StatusViewModel {
            tracker,
            workspace,
            shown: Shown::default(),
            notice_actions: Vec::new(),
            error_action: None,
            _subscriptions: subscriptions,
        };
        this.shown = this.compute(cx);
        this
    }

    pub fn mode(&self) -> StatusMode {
        self.shown.mode
    }

    pub fn is_idle(&self) -> bool {
        self.shown.mode == StatusMode::Idle
    }

    pub fn is_busy(&self) -> bool {
        self.shown.mode == StatusMode::Busy
    }

    pub fn is_error(&self) -> bool {
        self.shown.mode == StatusMode::Error
    }

    /// Idle text: a notice ("Cancelled"); during a merge, rebase or revert "{Operation}. Continue in Terminal." (R32,
    /// PARITY §5); else the checkout path, or a prompt when nothing is open.
    pub fn idle_text(&self) -> &SharedString {
        &self.shown.idle_text
    }

    /// What a row too narrow for the idle text shows in its place (the tooltip keeps the whole).
    pub fn idle_short(&self) -> Option<&SharedString> {
        self.shown.idle_short.as_ref()
    }

    /// The idle text is a notice (muted), not the checkout path.
    pub fn has_notice(&self) -> bool {
        self.shown.has_notice
    }

    /// An open submodule: "‹ Back to platform" follows the idle text (the superproject opens again). Shown with the
    /// path or a notice, not while Git works or an error shows.
    pub fn show_back(&self) -> bool {
        self.shown.show_back
    }

    /// "Back to platform".
    pub fn back_text(&self) -> &SharedString {
        &self.shown.back_text
    }

    pub fn busy_text(&self) -> &SharedString {
        &self.shown.busy_text
    }

    pub fn has_progress(&self) -> bool {
        self.shown.progress.is_some()
    }

    /// Determinate progress, 0–100.
    pub fn progress_value(&self) -> f64 {
        self.shown.progress.unwrap_or(0.0) * 100.0
    }

    /// "42%" beside the bar (C#: `ProgressPercent`); empty without determinate progress.
    pub fn progress_percent(&self) -> String {
        self.shown.progress.map(|value| format!("{:.0}%", (value * 100.0).round())).unwrap_or_default()
    }

    pub fn can_cancel(&self) -> bool {
        self.shown.can_cancel
    }

    pub fn error_text(&self) -> &SharedString {
        &self.shown.error_text
    }

    /// The error that is shown passes by itself: it is not drawn as a failure.
    pub fn error_is_quiet(&self) -> bool {
        self.shown.error_is_quiet
    }

    pub fn error_tooltip(&self) -> &SharedString {
        &self.shown.error_tooltip
    }

    /// The quiet buttons after the notice, shown only while the idle text is that notice.
    pub fn notice_actions(&self) -> &[NoticeAction] {
        &self.notice_actions
    }

    /// The button beside the error, while the error shows.
    pub fn error_action(&self) -> Option<&NoticeAction> {
        self.error_action.as_ref().filter(|_| self.is_error())
    }

    pub fn has_notice_actions(&self) -> bool {
        self.shown.mode == StatusMode::Idle && !self.notice_actions.is_empty()
    }

    /// What assistive technology announces when it changes.
    pub fn announcement(&self) -> String {
        match self.shown.mode {
            StatusMode::Busy => self.shown.busy_text.to_string(),
            StatusMode::Error => format!("Error: {}", self.shown.error_text),
            StatusMode::Idle if self.shown.has_notice && !self.notice_actions.is_empty() => format!(
                "{} ({})",
                self.shown.idle_text,
                self.notice_actions.iter().map(|action| action.label.to_string()).collect::<Vec<_>>().join(", ")
            ),
            StatusMode::Idle if self.shown.has_notice => self.shown.idle_text.to_string(),
            StatusMode::Idle => String::new(),
        }
    }

    fn update(&mut self, cx: &mut Context<Self>) {
        let shown = self.compute(cx);
        if shown != self.shown {
            self.shown = shown;
            self.notice_actions = self.tracker.read(cx).notice_actions().to_vec();
            self.error_action = self.tracker.read(cx).error_action().cloned();
            cx.notify();
        }
    }

    fn compute(&self, cx: &gpui::App) -> Shown {
        let tracker = self.tracker.read(cx);
        let session = self.workspace.read(cx).session();
        let current = tracker.current();
        let busy = current.is_some_and(|operation| tracker.is_progress_visible() && operation.is_running());
        let error = tracker.error();
        // (an error of what was done beside a download is not kept back until the download is over)
        let waits = |operation: &Operation| operation.options().background || operation.download().is_some();
        let mode = if error.is_some() && (!busy || current.is_some_and(waits)) {
            StatusMode::Error
        } else if busy {
            StatusMode::Busy
        } else {
            StatusMode::Idle
        };
        let notice = tracker.notice().cloned();
        let idle_text = match (&notice, session) {
            (Some(notice), _) => notice.clone(),
            (None, Some(session)) => match &session.status.operation {
                Some(operation) if operation != CHERRY_PICK_IN_PROGRESS => match operation.as_str() {
                    MERGE_IN_PROGRESS if session.status.may_have_conflicts() => {
                        format!("{}.", operation_line(operation, true))
                    }
                    // (the band says that a merge is in progress; the row has room for this much)
                    MERGE_IN_PROGRESS => "Commit to finish the merge.".to_string(),
                    _ if session.status.may_have_conflicts() => format!("{}.", operation_line(operation, true)),
                    _ => format!("{operation}. Continue in Terminal."),
                }
                .into(),
                _ => session.checkout_path().into(),
            },
            (None, None) => "No repository is open".into(),
        };
        Shown {
            mode,
            idle_text,
            has_notice: notice.is_some(),
            idle_short: tracker.notice_short().cloned().or_else(|| {
                let (notice, session) = notice.as_ref().zip(session)?;
                let long = unread_notice(&session.status)?;
                (long == notice.as_ref()).then(|| unread_short(&session.status)).flatten().map(SharedString::from)
            }),
            // Only what is drawn: an operation that ends before its progress shows changes nothing on screen.
            busy_text: current.filter(|_| busy).map(|operation| operation.text().clone()).unwrap_or_default(),
            progress: current.filter(|_| busy).and_then(|operation| operation.progress()),
            can_cancel: busy && current.is_some_and(|operation| operation.can_cancel()),
            error_text: error.map(|error| SharedString::from(error.summary.clone())).unwrap_or_default(),
            error_tooltip: error.map(|error| SharedString::from(error.details.clone())).unwrap_or_default(),
            error_is_quiet: error.is_some() && tracker.error_is_quiet(),
            notice_labels: tracker
                .notice_actions()
                .iter()
                .map(|action| (action.label.clone(), action.tooltip.clone()))
                .collect(),
            error_label: tracker.error_action().map(|action| action.label.clone()),
            show_back: mode == StatusMode::Idle && session.is_some_and(|session| session.superproject.is_some()),
            back_text: match session.and_then(|session| session.superproject.as_ref()) {
                Some(superproject) => format!("Back to {}", superproject.name()).into(),
                None => "Back".into(),
            },
        }
    }
}
