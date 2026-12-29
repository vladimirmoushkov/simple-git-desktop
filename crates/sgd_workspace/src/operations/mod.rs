//! What is running, the error that stays, notices and Cancel. Port of `Operations/OperationTracker.cs`.
//!
//! `OperationTracker` is a GPUI entity: the status row renders it, commands follow its `StateChanged` event. An
//! operation is started on the UI thread and gives an `OperationHandle`, which worker threads use to report text and
//! progress (coalesced, applied on the UI thread) and to read the operation's `Cancel` token. It is ended on the UI
//! thread with `complete`, `fail`, `cancelled` or `finish` (the C# `RunAsync` outcome rules).
//!
//! ```ignore
//! let handle = tracker.update(cx, |t, cx| t.start("Fetching origin…", OperationOptions::WRITE, cx))?;
//! cx.spawn(async move |_, cx| {
//!     let work = handle.clone();
//!     let result = cx.background_spawn(async move { git.fetch(&location, work.cancel(), &|p| work.report(None, p.fraction)) }).await;
//!     tracker.update(cx, |t, cx| t.finish(handle.id(), &result, None, cx))
//! })
//! ```

mod git_operation_progress;

pub use crate::settings::Mirror;
pub use git_operation_progress::GitOperationProgress;

use futures::channel::mpsc::{UnboundedSender, unbounded};
use futures::channel::oneshot;
use futures::future::{BoxFuture, Shared as SharedFuture, join_all, select};
use futures::{FutureExt as _, StreamExt as _};
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, SharedString, Task, Window};
use sgd_core::{Cancel, Linked, Progress};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Progress becomes visible only after this delay, so short reads do not flash.
pub const PROGRESS_DELAY: Duration = Duration::from_millis(150);

/// Follows the text of a write that the window waits for before it closes.
pub const CLOSING_SUFFIX: &str = " · closing when done";

/// The app quits and nobody asked first: how long a change of the person's files has to end by itself, and how long after its
/// Cancel to take away what it was about to write. Together less than the 200 ms that GPUI gives, which ends the process then.
pub const QUIT_PATIENCE: Duration = Duration::from_millis(100);
pub const QUIT_CLEANUP: Duration = Duration::from_millis(60);

/// Done when no write runs any more, or when the time for it is over.
pub type Settled = SharedFuture<BoxFuture<'static, ()>>;

/// How an operation behaves in the status row and against other operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperationOptions {
    /// A Cancel button is offered (until `enter_finishing`).
    pub can_cancel: bool,
    /// What this write is, when it may start beside one that only downloads.
    pub beside: Option<Beside>,
    /// A write (fetch, commit, stage, switch…): only one runs at a time, and commands that would conflict are
    /// disabled while it runs (`is_writing`).
    pub exclusive: bool,
    /// A write that brings data from a server or sends it there (fetch, pull, push, clone). Closing the window cancels
    /// it as long as it can be cancelled. Every other write changes the person's own files here, and the window waits
    /// for it, also when it offers Cancel (`ends_with_the_window`).
    pub transfer: bool,
    /// Automatic work the user did not start (a refresh, a history page): it does not clear an error that is shown,
    /// and while an error is shown the status row keeps the error instead of this operation's text.
    pub background: bool,
}

impl OperationOptions {
    pub const READ: Self =
        Self { can_cancel: true, beside: None, exclusive: false, transfer: false, background: false };
    pub const BACKGROUND_READ: Self = Self { background: true, ..Self::READ };
    pub const WRITE: Self = Self { exclusive: true, ..Self::READ };
    pub const UNCANCELLABLE_WRITE: Self = Self { can_cancel: false, ..Self::WRITE };
    pub const TRANSFER: Self = Self { transfer: true, ..Self::WRITE };
}

impl OperationOptions {
    /// The same write, allowed to start while another one only downloads and leaves `what` free.
    pub const fn beside(mut self, what: Beside) -> Self {
        self.beside = Some(what);
        self
    }
}

impl Default for OperationOptions {
    fn default() -> Self {
        Self::READ
    }
}

/// The tip of a control that a running write holds off.
pub const WAIT_FOR_WRITE: &str = "Wait for the running Git operation to finish";

/// What an operation gets large files for. The engine has let the write lock go while they come, and a control is free
/// then only if using it cannot make the operation stop at its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Download {
    /// A switch that leaves the changes where they are, a new worktree, "Download LFS files".
    Checkout,
    /// Applying or popping a stash: staged changes can stop it.
    Stash,
    /// These two refuse what is staged, and what was committed or checked out meanwhile.
    Merge,
    Pick,
    /// It fetches itself, and merges what came.
    Pull,
    /// The changes are on their way through a stash.
    Stashed,
}

impl Download {
    fn frees(self, what: Beside) -> bool {
        match self {
            Self::Checkout => true,
            Self::Stash => matches!(what, Beside::Fetch | Beside::NewBranch),
            Self::Merge | Self::Pick => what == Beside::Fetch,
            Self::Pull | Self::Stashed => false,
        }
    }

    /// The tip of what is not free meanwhile.
    fn reason(self) -> &'static str {
        match self {
            Self::Checkout | Self::Stash | Self::Stashed => {
                "Large files are still being downloaded. Wait until that is done or cancel it."
            }
            Self::Merge => {
                "Large files are still being downloaded. Wait until that is done or cancel it. A change now would stop \
                 the merge."
            }
            Self::Pick => {
                "Large files are still being downloaded. Wait until that is done or cancel it. A change now would stop \
                 the pick."
            }
            Self::Pull => {
                "Large files are still being downloaded. Wait until that is done or cancel it. A change now would stop \
                 the pull."
            }
        }
    }
}

/// A write that may start while another one only downloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Beside {
    /// Stage or unstage: files, lines.
    Stage,
    Commit,
    NewBranch,
    Fetch,
}

/// A quiet text button after a notice in the status row ("Undo", "Speed up"). Running it clears the notice first.
/// At most two per notice.
#[derive(Clone)]
pub struct NoticeAction {
    /// The button's text, also its accessible name.
    pub label: SharedString,
    /// What it does, in a sentence (the tooltip).
    pub tooltip: Option<SharedString>,
    pub run: crate::Handler,
}

impl NoticeAction {
    pub fn new(label: impl Into<SharedString>, run: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self { label: label.into(), tooltip: None, run: Rc::new(run) }
    }

    pub fn with_tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }
}

impl std::fmt::Debug for NoticeAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NoticeAction").field("label", &self.label).field("tooltip", &self.tooltip).finish()
    }
}

/// An error shown in the status row until dismissed or until the user starts another operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationError {
    /// The headline, shown in the status row and as the Details dialog's headline.
    pub summary: String,
    /// Full text for the Details dialog.
    pub details: String,
    /// The operation text it came from, if any (the Details dialog's title).
    pub operation: Option<String>,
}

impl OperationError {
    /// C#: `From(Exception)`: the error's message (for a `GitError`, Git's text).
    pub fn from_error(error: &anyhow::Error, operation: Option<&str>) -> Self {
        Self::from_text(&error.to_string(), operation)
    }

    pub fn from_text(text: &str, operation: Option<&str>) -> Self {
        let text = text.trim();
        let summary = Self::headline(text);
        Self {
            summary: if summary.is_empty() { "The operation failed.".to_string() } else { summary },
            details: text.to_string(),
            operation: operation.map(str::to_string),
        }
    }

    /// The line that says what went wrong. Git prints informational lines first ("Preparing worktree (new branch …)",
    /// "Cloning into …") and the error after them, so the headline is the first `fatal:` line, else the first
    /// `error:` line, else the first line. Only the first paragraph counts: where the app explains a failure itself
    /// it writes the explanation first and Git's output after a blank line. The line is said without its `fatal:` or
    /// `error:`; the full text stays in the details.
    pub fn headline(text: &str) -> String {
        let mut line = Self::headline_line(text);
        while let Some(rest) = line.strip_prefix("fatal: ").or_else(|| line.strip_prefix("error: ")) {
            line = rest.to_string();
        }
        line
    }

    /// The line [`Self::headline`] says, as it is written.
    fn headline_line(text: &str) -> String {
        let text = text.trim().replace("\r\n", "\n").replace('\r', "\n");
        let paragraph = text.split("\n\n").next().unwrap_or("");
        let lines: Vec<&str> = paragraph.split('\n').map(str::trim).filter(|line| !line.is_empty()).collect();
        // A merge that stopped at conflicts: Git's first line ("Auto-merging <file>") says nothing about that.
        if lines.contains(&"Automatic merge failed; fix conflicts and then commit the result.") {
            return "The merge stopped at conflicts. Resolve them and commit, or abort the merge.".to_string();
        }
        // A refused Abort or Skip that says what to do: that sentence, which the engine puts after Git's words.
        if lines.iter().any(|line| line.starts_with("error:"))
            && let Some(advice) = lines.last().filter(|line| line.ends_with(", and try again."))
        {
            return advice.to_string();
        }
        // A move back that was refused (Abort): the line that names the file in the way, not the summary under it.
        if lines.iter().any(|line| line.starts_with("fatal: Could not reset index file"))
            && let Some(blocker) = lines.iter().find(|line| line.starts_with("error:"))
        {
            return blocker.to_string();
        }
        lines
            .iter()
            .find(|line| line.starts_with("fatal:"))
            .or_else(|| lines.iter().find(|line| line.starts_with("error:")))
            .or_else(|| lines.first())
            .map(|line| line.to_string())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationState {
    Running,
    Cancelling,
    Finishing,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OperationId(u64);

/// A running operation, as the status row shows it. C#: `Operation`.
pub struct Operation {
    id: OperationId,
    options: OperationOptions,
    started: Instant,
    text: SharedString,
    progress: Option<f64>,
    state: OperationState,
    /// Cancel is offered whatever the options say: it waits for a program of the person's, or a step runs that can stop.
    waits: bool,
    /// A transfer has come to what it changes here: from then on it is a write as any other.
    is_local: bool,
    /// The window closes after this: the text says so.
    is_last: bool,
    /// Large files come from a server for this now.
    download: Option<Download>,
    cancel: Cancel,
    shared: Arc<Shared>,
    _link: Option<Linked>,
}

impl Operation {
    pub fn id(&self) -> OperationId {
        self.id
    }

    pub fn options(&self) -> OperationOptions {
        self.options
    }

    pub fn started(&self) -> Instant {
        self.started
    }

    pub fn text(&self) -> &SharedString {
        &self.text
    }

    /// Determinate progress from 0 to 1 when Git reports it; `None` for indeterminate.
    pub fn progress(&self) -> Option<f64> {
        self.progress
    }

    pub fn progress_percent(&self) -> String {
        self.progress.map(|value| format!("{:.0}%", (value * 100.0).round())).unwrap_or_default()
    }

    pub fn state(&self) -> OperationState {
        self.state
    }

    pub fn is_running(&self) -> bool {
        matches!(self.state, OperationState::Running | OperationState::Cancelling | OperationState::Finishing)
    }

    /// Cancel is offered right now (not while finishing, not after Cancel was pressed).
    pub fn can_cancel(&self) -> bool {
        (self.options.can_cancel || self.waits) && self.state == OperationState::Running
    }

    /// Closing the window cancels it: a read, or a transfer that can still be stopped and has changed nothing here.
    pub fn ends_with_the_window(&self) -> bool {
        self.can_cancel() && (!self.options.exclusive || self.options.transfer && !self.is_local)
    }

    /// The text without what the close guard added.
    fn own_text(&self) -> &str {
        self.text.strip_suffix(CLOSING_SUFFIX).unwrap_or(&self.text)
    }

    fn say(&mut self, text: SharedString) {
        self.text = if self.is_last { format!("{text}{CLOSING_SUFFIX}").into() } else { text };
    }

    fn set_last(&mut self, is_last: bool) {
        let own = SharedString::from(self.own_text().to_string());
        self.is_last = is_last;
        // ("Cancelling…" stays as it is: whether the window goes then depends on who pressed Cancel)
        if self.state != OperationState::Cancelling {
            self.say(own);
        }
    }

    /// What large files come from a server for now: the write lock is free meanwhile.
    pub fn download(&self) -> Option<Download> {
        self.download.filter(|_| self.is_running())
    }

    pub fn cancel_token(&self) -> &Cancel {
        &self.cancel
    }

    /// Reads the token of a later step (`OperationHandle::offer_cancel_of`), from any thread.
    pub fn step_cancel(&self) -> impl Fn() -> Option<Cancel> + Send + 'static {
        let shared = self.shared.clone();
        move || shared.step.lock().unwrap().clone()
    }

    /// Cancels what runs now: the step's own token while there is one. Under the lock, so a step that ends at this
    /// moment either sees the press (`StepCancel::drop`) or is gone before it.
    fn cancel_now(&self) {
        let step = self.shared.step.lock().unwrap();
        step.as_ref().unwrap_or(&self.cancel).cancel();
    }

    /// Cancels it from any thread, unless it has come to what must be finished: also when the worker has said so and
    /// nobody has read it.
    fn stop_unless_finishing(&self) -> impl FnOnce() + Send + use<> {
        let (shared, cancel, offered) = (self.shared.clone(), self.cancel.clone(), self.can_cancel());
        move || {
            let can_cancel = {
                let pending = shared.pending.lock().unwrap();
                pending.finishing.is_none() && (offered || pending.offered || pending.waiting.is_some())
            };
            if can_cancel {
                shared.step.lock().unwrap().as_ref().unwrap_or(&cancel).cancel();
            }
        }
    }

    fn apply(&mut self, text: Option<SharedString>, progress: Option<Option<f64>>) {
        if !self.is_running() {
            return;
        }
        if let Some(text) = text
            && self.state != OperationState::Cancelling
        {
            self.say(text);
        }
        if let Some(progress) = progress {
            self.progress = progress.map(|value| value.clamp(0.0, 1.0));
        }
    }
}

/// What worker threads posted and the UI thread has not applied yet.
#[derive(Default)]
struct Pending {
    text: Option<SharedString>,
    /// `Some(None)` clears determinate progress.
    progress: Option<Option<f64>>,
    /// `Some(text)` enters the finishing phase.
    finishing: Option<Option<SharedString>>,
    /// The person's program is waited for, with this text. Of this and `finishing` the later one is kept.
    waiting: Option<SharedString>,
    /// The step that runs can stop, so Cancel is offered. Of this and `finishing` the later one is kept.
    offered: bool,
    /// A later step brought a token of its own (`OperationHandle::offer_cancel_of`).
    renewed: bool,
    /// That step has ended: its token is gone.
    ended: bool,
    /// Large files come, or no longer.
    download: Option<Option<Download>>,
    posted: bool,
}

struct Shared {
    id: OperationId,
    pending: Mutex<Pending>,
    cancelled_notice: Mutex<Option<SharedString>>,
    /// The token that Cancel cancels in place of the operation's own, once a later step brought one.
    step: Mutex<Option<Cancel>>,
    /// What the work says it downloads large files for, if it may be left alone meanwhile (`OperationHandle::downloads_for`).
    downloads_for: Mutex<Option<Download>>,
    /// Hears when the job on the worker has ended, on whatever thread and way (`OperationHandle::job`).
    job: Mutex<Option<oneshot::Receiver<()>>>,
    /// The app quits: nothing on the UI thread follows this work any more.
    quits: AtomicBool,
    wake: UnboundedSender<OperationId>,
}

impl Shared {
    fn post(&self, change: impl FnOnce(&mut Pending)) {
        let mut pending = self.pending.lock().unwrap();
        change(&mut pending);
        if !std::mem::replace(&mut pending.posted, true) {
            let _ = self.wake.unbounded_send(self.id);
        }
    }
}

/// A later step with a token of its own runs while this lives (`OperationHandle::offer_cancel_of`). Dropped on every way
/// out of the step, a panic included.
pub struct StepCancel {
    operation: Cancel,
    shared: Arc<Shared>,
}

impl Drop for StepCancel {
    fn drop(&mut self) {
        {
            let mut step = self.shared.step.lock().unwrap();
            if step.take().is_some_and(|own| own.is_cancelled()) {
                self.operation.cancel();
            }
        }
        self.shared.post(|pending| {
            pending.ended = true;
            pending.renewed = false;
            pending.offered = false;
        });
    }
}

/// The worker side of an operation: report text and progress from any thread, and pass `cancel()` to Git.
#[derive(Clone)]
pub struct OperationHandle {
    id: OperationId,
    cancel: Cancel,
    shared: Arc<Shared>,
}

impl OperationHandle {
    pub fn id(&self) -> OperationId {
        self.id
    }

    pub fn cancel(&self) -> &Cancel {
        &self.cancel
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// The operation's job for a worker. `OperationTracker::settle_at_quit` waits until it has ended.
    pub(crate) fn job<F: Future>(&self, work: F) -> impl Future<Output = F::Output> + use<F> {
        let (runs, ended) = oneshot::channel::<()>();
        *self.shared.job.lock().unwrap() = Some(ended);
        async move {
            let result = work.await;
            drop(runs);
            result
        }
    }

    /// The app quits while this runs: what the UI thread does after the work will not be done.
    pub fn app_quits(&self) -> bool {
        self.shared.quits.load(Ordering::SeqCst)
    }

    /// Updates text and/or progress. Safe from any thread; reports are coalesced until the UI thread applies them.
    pub fn report(&self, text: Option<&str>, progress: Option<f64>) {
        self.shared.post(|pending| {
            if let Some(text) = text {
                pending.text = Some(SharedString::from(text.to_string()));
            }
            if let Some(progress) = progress {
                pending.progress = Some(Some(progress));
            }
        });
    }

    /// Clears determinate progress (back to indeterminate).
    pub fn clear_progress(&self) {
        self.shared.post(|pending| pending.progress = Some(None));
    }

    /// The operation reached a phase that must finish (for example "Finishing commit…"): Cancel is withdrawn.
    pub fn enter_finishing(&self, text: Option<&str>) {
        self.shared.post(|pending| {
            pending.finishing = Some(text.map(|t| SharedString::from(t.to_string())));
            pending.waiting = None;
            pending.offered = false;
        });
    }

    /// The step that runs now can be stopped: Cancel is offered until `enter_finishing`, also in an operation that does
    /// not offer it otherwise.
    pub fn offer_cancel(&self) {
        self.shared.post(|pending| {
            pending.offered = true;
            pending.finishing = None;
        });
    }

    /// As `offer_cancel` for a step that runs with `token` instead of the operation's own, which may be used up (the
    /// stashed changes coming back after a Cancel): Cancel is offered again and cancels `token`, until the returned guard
    /// is dropped. Then Cancel means the operation's own token again; a Cancel pressed during the step cancels that one
    /// too, so it is never lost.
    #[must_use]
    pub fn offer_cancel_of(&self, token: Cancel) -> StepCancel {
        *self.shared.step.lock().unwrap() = Some(token);
        self.shared.post(|pending| {
            pending.renewed = true;
            pending.ended = false;
            pending.offered = true;
            pending.finishing = None;
        });
        StepCancel { operation: self.cancel.clone(), shared: self.shared.clone() }
    }

    /// The operation waits for a program of the person's: Cancel is offered until `enter_finishing`, also in an operation
    /// that does not offer it otherwise.
    pub fn wait_for_program(&self, text: &str) {
        self.shared.post(|pending| {
            pending.waiting = Some(SharedString::from(text.to_string()));
            pending.finishing = None;
            pending.text = None;
            // what was counted before is done: a full bar beside the wait would look like the end
            pending.progress = Some(None);
        });
    }

    /// What this work downloads large files for. Said by work that holds nothing while they come and that a person may
    /// work beside; None takes it back for a later step.
    pub fn downloads_for(&self, download: Option<Download>) {
        *self.shared.downloads_for.lock().unwrap() = download;
    }

    /// Large files come from a server now, or no longer (`GitOperationProgress`).
    pub(crate) fn downloading(&self, now: bool) {
        let download = now.then(|| *self.shared.downloads_for.lock().unwrap()).flatten();
        self.shared.post(|pending| pending.download = Some(download));
    }

    /// What the status row says after a Cancel, in place of "Cancelled".
    pub fn say_when_cancelled(&self, notice: &str) {
        *self.shared.cancelled_notice.lock().unwrap() = Some(SharedString::from(notice.to_string()));
    }

    /// The `progress` argument for a write that may sign commits: while the signing program is waited for, the status row
    /// says so and offers Cancel. Before and after, the operation is as it was, with `text`.
    pub fn signing_progress(&self, text: &str) -> impl Fn(Progress) + Send + 'static {
        let (handle, text) = (self.clone(), text.to_string());
        let waited = std::sync::atomic::AtomicBool::new(false);
        move |progress| {
            if progress.phase == Progress::SIGNING {
                waited.store(true, std::sync::atomic::Ordering::SeqCst);
                handle.wait_for_program(&format!("{}…", Progress::SIGNING));
            } else if waited.swap(false, std::sync::atomic::Ordering::SeqCst) {
                match progress.can_cancel {
                    true => handle.report(Some(&text), None),
                    false => handle.enter_finishing(Some(&text)),
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationEvent {
    /// Busy, writing, error or notice changed (command enable state follows it). `writing` is `is_writing` when it
    /// was raised: GPUI delivers events after the update, when a write that started and ended in it is over (C#'s
    /// event is synchronous and reads `IsWriting` then).
    StateChanged { writing: bool },
    /// A write ended, in this state (`Completed`, `Failed` or `Cancelled`). Comes before the change of the state.
    WriteEnded { id: OperationId, state: OperationState },
}

/// One place that owns what is running: the status row shows `current` (after 150 ms), the error that stays until
/// dismissed, and Cancel. Writes are exclusive; `is_writing` disables conflicting commands. C#: `OperationTracker`.
pub struct OperationTracker {
    running: Vec<Operation>,
    current: Option<OperationId>,
    error: Option<OperationError>,
    notice: Option<SharedString>,
    /// The buttons shown: the notice's own and the standing one.
    notice_actions: Vec<NoticeAction>,
    own_actions: Vec<NoticeAction>,
    /// What a row without room for the notice says in its place.
    notice_short: Option<SharedString>,
    /// A button that stays, beside a notice or the idle text, while what it does is there to do.
    standing_action: Option<NoticeAction>,
    error_action: Option<NoticeAction>,
    /// The error passes by itself and is no failure of the person's: it is not shown as one.
    error_is_quiet: bool,
    said: u64,
    ended_downloads_for: Option<Download>,
    progress_visible: bool,
    reveal: Task<()>,
    next_id: u64,
    wake: UnboundedSender<OperationId>,
    settled: Option<Settled>,
    _pump: Task<()>,
    _quit: gpui::Subscription,
}

impl EventEmitter<OperationEvent> for OperationTracker {}

/// Runs these on a worker: what a Cancel calls could hang.
fn stop_all<F: FnOnce() + Send + 'static>(stops: Vec<F>, executor: &gpui::BackgroundExecutor) {
    let stop = async move { stops.into_iter().for_each(|stop| stop()) };
    executor.spawn(crate::threading::caught(stop)).detach();
}

/// Starting a write while another write runs (C#: `InvalidOperationException`).
pub const ANOTHER_WRITE_RUNS: &str = "Another Git operation is running.";

impl OperationTracker {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (wake, mut posted) = unbounded::<OperationId>();
        let pump = cx.spawn(async move |this, cx| {
            while let Some(first) = posted.next().await {
                let mut ids = vec![first];
                while let Ok(more) = posted.try_recv() {
                    ids.push(more);
                }
                if this.update(cx, |tracker, cx| tracker.apply_posted(&ids, cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            running: Vec::new(),
            current: None,
            error: None,
            error_is_quiet: false,
            notice: None,
            notice_actions: Vec::new(),
            own_actions: Vec::new(),
            notice_short: None,
            standing_action: None,
            error_action: None,
            said: 0,
            ended_downloads_for: None,
            progress_visible: false,
            reveal: Task::ready(()),
            next_id: 1,
            wake,
            settled: None,
            _pump: pump,
            _quit: cx.on_app_quit(|tracker, cx| tracker.settle_at_quit(cx)),
        }
    }

    /// The app quits. Where nobody could ask the person first (the Dock's Quit, logging out, Windows shutting down), a
    /// write may be running, and the process ends soon whatever it does; its lock files would stay, and stop the next
    /// write. So what ends with the window is cancelled now, and what changes the person's files gets `QUIT_PATIENCE` to
    /// end by itself; then it is cancelled too, unless it must finish, and has `QUIT_CLEANUP` to clean up. It is never
    /// waited for longer, whatever hangs. Nothing new is started.
    pub(crate) fn settle_at_quit(&mut self, cx: &mut Context<Self>) -> Settled {
        if let Some(settled) = &self.settled {
            return settled.clone();
        }
        let (mut jobs, mut now, mut later) = (Vec::new(), Vec::new(), Vec::new());
        for operation in self.running.iter().filter(|operation| operation.options.exclusive) {
            operation.shared.quits.store(true, Ordering::SeqCst);
            let Some(ended) = operation.shared.job.lock().unwrap().take() else { continue };
            jobs.push(ended);
            let stops = if operation.ends_with_the_window() { &mut now } else { &mut later };
            stops.push(operation.stop_unless_finishing());
        }
        let settled = if jobs.is_empty() {
            futures::future::ready(()).boxed()
        } else {
            let executor = cx.background_executor().clone();
            stop_all(now, &executor);
            let patience = executor.timer(QUIT_PATIENCE);
            async move {
                let ended = join_all(jobs);
                if let futures::future::Either::Right((_, ended)) = select(ended, patience).await {
                    stop_all(later, &executor);
                    select(ended, executor.timer(QUIT_CLEANUP)).await;
                }
            }
            .boxed()
        };
        self.settled.insert(settled.shared()).clone()
    }

    /// The operation the status row describes and Cancel acts on: a running write; else the newest operation the
    /// user started; else the newest automatic one. A refresh or a read that starts during a fetch does not take the
    /// row from the fetch, so Cancel always cancels what the row names.
    pub fn current(&self) -> Option<&Operation> {
        self.current.and_then(|id| self.get(id))
    }

    pub fn get(&self, id: OperationId) -> Option<&Operation> {
        self.running.iter().find(|operation| operation.id == id)
    }

    pub fn running(&self) -> &[Operation] {
        &self.running
    }

    pub fn is_busy(&self) -> bool {
        !self.running.is_empty()
    }

    /// An exclusive operation (a write) is running.
    pub fn is_writing(&self) -> bool {
        self.running.iter().any(|operation| operation.options.exclusive)
    }

    /// Why `what` cannot start now: a write runs that does not leave it free.
    pub fn holds_off(&self, what: Beside) -> Option<&'static str> {
        let mut writes = self.running.iter().filter(|operation| operation.options.exclusive);
        let holds = writes.any(|operation| !operation.download().is_some_and(|download| download.frees(what)));
        self.writing_reason().filter(|_| holds)
    }

    /// The tip of a control that is off while a write runs; `None` with no write.
    pub fn writing_reason(&self) -> Option<&'static str> {
        let mut writes = self.running.iter().filter(|operation| operation.options.exclusive).peekable();
        writes.peek()?;
        // (a short write beside the download does not change what the download says)
        Some(writes.find_map(Operation::download).map_or(WAIT_FOR_WRITE, Download::reason))
    }

    /// Large files come from a server for a running write.
    pub fn is_downloading(&self) -> bool {
        self.running.iter().any(|operation| operation.download().is_some())
    }

    /// The current operation has run for at least `PROGRESS_DELAY`.
    pub fn is_progress_visible(&self) -> bool {
        self.progress_visible
    }

    pub fn error(&self) -> Option<&OperationError> {
        self.error.as_ref()
    }

    /// The button beside the error.
    pub fn error_action(&self) -> Option<&NoticeAction> {
        self.error_action.as_ref()
    }

    pub fn has_error(&self) -> bool {
        self.error.is_some()
    }

    /// Muted text that replaces the idle text after an operation ("Cancelled", "Settings saved").
    pub fn notice(&self) -> Option<&SharedString> {
        self.notice.as_ref()
    }

    /// The quiet buttons after `notice` (empty for most notices); they go with it.
    pub fn notice_actions(&self) -> &[NoticeAction] {
        &self.notice_actions
    }

    fn foremost(&self) -> Option<OperationId> {
        fn rank(operation: &Operation) -> u8 {
            if operation.options.exclusive {
                2
            } else if operation.options.background {
                0
            } else {
                1
            }
        }
        let mut best: Option<&Operation> = None;
        for operation in &self.running {
            if best.is_none_or(|b| rank(operation) >= rank(b)) {
                best = Some(operation);
            }
        }
        best.map(|operation| operation.id)
    }

    /// Starts an operation. A user-started operation clears the shown error and notice. Starting a write while
    /// another write runs is an error (`ANOTHER_WRITE_RUNS`); check `is_writing` (commands do) first.
    pub fn start(
        &mut self,
        text: impl Into<SharedString>,
        options: OperationOptions,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<OperationHandle> {
        self.start_linked(text, options, None, cx)
    }

    /// As `start`, with a token whose cancellation also cancels the operation (C#: the `cancellation` argument).
    pub fn start_linked(
        &mut self,
        text: impl Into<SharedString>,
        options: OperationOptions,
        linked: Option<&Cancel>,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<OperationHandle> {
        let is_held_off = match options.beside {
            Some(what) => self.holds_off(what).is_some(),
            None => self.is_writing(),
        };
        if options.exclusive && is_held_off {
            anyhow::bail!(ANOTHER_WRITE_RUNS);
        }
        let id = OperationId(self.next_id);
        self.next_id += 1;
        let (cancel, link) = match linked {
            Some(parent) => {
                let link = parent.child();
                (link.token().clone(), Some(link))
            }
            None => (Cancel::new(), None),
        };
        let shared = Arc::new(Shared {
            id,
            pending: Mutex::new(Pending::default()),
            cancelled_notice: Mutex::new(None),
            step: Mutex::new(None),
            downloads_for: Mutex::new(None),
            job: Mutex::new(None),
            quits: AtomicBool::new(false),
            wake: self.wake.clone(),
        });
        let operation = Operation {
            id,
            options,
            started: cx.background_executor().now(),
            text: text.into(),
            progress: None,
            state: OperationState::Running,
            waits: false,
            is_local: false,
            is_last: false,
            download: None,
            cancel: cancel.clone(),
            shared: shared.clone(),
            _link: link,
        };
        if !options.background {
            self.set_error(None);
            self.set_notice(None, Vec::new());
        }
        self.running.push(operation);
        if self.foremost() == Some(id) {
            self.current = Some(id);
            self.progress_visible = false;
            self.schedule_reveal(id, cx);
        }
        self.raise_state(cx);
        Ok(OperationHandle { id, cancel, shared })
    }

    /// Updates text and/or progress from the UI thread (applied at once).
    pub fn report(&mut self, id: OperationId, text: Option<&str>, progress: Option<f64>, cx: &mut Context<Self>) {
        if let Some(operation) = self.running.iter_mut().find(|o| o.id == id) {
            operation.apply(text.map(|t| SharedString::from(t.to_string())), progress.map(Some));
            cx.notify();
        }
    }

    /// The operation reached a phase that must finish: Cancel is withdrawn (UI thread; workers use the handle).
    pub fn enter_finishing(&mut self, id: OperationId, text: Option<&str>, cx: &mut Context<Self>) {
        self.apply_finishing(id, text.map(|t| SharedString::from(t.to_string())));
        cx.notify();
    }

    fn apply_finishing(&mut self, id: OperationId, text: Option<SharedString>) {
        if let Some(operation) = self.running.iter_mut().find(|o| o.id == id) {
            if operation.state != OperationState::Running && operation.state != OperationState::Cancelling {
                return;
            }
            operation.state = OperationState::Finishing;
            operation.waits = false;
            operation.is_local = true;
            if let Some(text) = text {
                operation.say(text);
            }
        }
    }

    fn apply_posted(&mut self, ids: &[OperationId], cx: &mut Context<Self>) {
        // (what is free changed: the commands hear it)
        let mut freed = false;
        for id in ids {
            let Some(index) = self.running.iter().position(|o| o.id == *id) else { continue };
            let pending = {
                let mut pending = self.running[index].shared.pending.lock().unwrap();
                std::mem::take(&mut *pending)
            };
            if let Some(text) = pending.finishing {
                self.apply_finishing(*id, text);
            }
            if let Some(text) = pending.waiting {
                let operation = &mut self.running[index];
                if matches!(operation.state, OperationState::Running | OperationState::Finishing) {
                    operation.state = OperationState::Running;
                    operation.waits = true;
                    // (a program is waited for to sign a commit, which is made here)
                    operation.is_local = true;
                    operation.say(text);
                }
            }
            let operation = &mut self.running[index];
            if pending.renewed && matches!(operation.state, OperationState::Cancelling | OperationState::Finishing) {
                operation.state = OperationState::Running;
            }
            if pending.ended {
                operation.waits = false;
                // with the operation's own token used up a Cancel would do nothing
                if operation.cancel.is_cancelled()
                    && matches!(operation.state, OperationState::Running | OperationState::Finishing)
                {
                    operation.state = OperationState::Cancelling;
                    operation.text = "Cancelling…".into();
                }
            }
            if pending.offered && matches!(operation.state, OperationState::Running | OperationState::Finishing) {
                operation.state = OperationState::Running;
                operation.waits = true;
            }
            if let Some(download) = pending.download {
                freed |= std::mem::replace(&mut self.running[index].download, download) != download;
            }
            self.running[index].apply(pending.text, pending.progress);
        }
        match freed {
            true => self.raise_state(cx),
            false => cx.notify(),
        }
    }

    /// Ends the operation successfully; `notice` replaces the idle text until the next one, with `actions` after it
    /// (at most two). Cancel was pressed but the work finished anyway: this reports what happened, not "Cancelled".
    pub fn complete(
        &mut self,
        id: OperationId,
        notice: Option<SharedString>,
        actions: Vec<NoticeAction>,
        cx: &mut Context<Self>,
    ) {
        self.end(id, OperationState::Completed, notice, None, actions, cx);
    }

    /// Ends the operation with an error that stays in the status row.
    pub fn fail(&mut self, id: OperationId, error: OperationError, cx: &mut Context<Self>) {
        self.end(id, OperationState::Failed, None, Some(error), Vec::new(), cx);
    }

    /// Ends the operation with something that is said as an error is, but in the colours of a notice: it passes by
    /// itself.
    pub fn fail_quietly(&mut self, id: OperationId, error: OperationError, cx: &mut Context<Self>) {
        self.fail(id, error, cx);
        self.error_is_quiet = true;
    }

    pub fn error_is_quiet(&self) -> bool {
        self.error_is_quiet
    }

    /// Ends the operation with `error`'s message; the operation's text becomes the Details dialog's title.
    pub fn fail_with(&mut self, id: OperationId, error: &anyhow::Error, cx: &mut Context<Self>) {
        let text = self.get(id).map(|operation| operation.own_text().to_string());
        self.fail(id, OperationError::from_error(error, text.as_deref()), cx);
    }

    /// Ends the operation as cancelled (the status row reads "Cancelled", or what `say_when_cancelled` gave).
    pub fn cancelled(&mut self, id: OperationId, cx: &mut Context<Self>) {
        let notice = self.get(id).and_then(|operation| operation.shared.cancelled_notice.lock().unwrap().clone());
        self.end(id, OperationState::Cancelled, notice.or(Some("Cancelled".into())), None, Vec::new(), cx);
    }

    /// Ends the operation by the outcome of its work (C#: `RunAsync`'s handlers): completed with `completed_notice`;
    /// cancelled when the work failed with `Cancelled` after Cancel was requested; otherwise failed. Returns whether
    /// the work succeeded.
    pub fn finish<T>(
        &mut self,
        id: OperationId,
        result: &anyhow::Result<T>,
        completed_notice: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> bool {
        match result {
            Ok(_) => {
                self.complete(id, completed_notice, Vec::new(), cx);
                true
            }
            Err(error) if sgd_core::is_cancelled(error) && self.get(id).is_some_and(|o| o.cancel.is_cancelled()) => {
                self.cancelled(id, cx);
                false
            }
            Err(error) => {
                self.fail_with(id, error, cx);
                false
            }
        }
    }

    /// Runs `work` as an operation on a background thread and ends the operation by its outcome (C#: `RunAsync`).
    /// Resolves to the work's value when it succeeded; `None` when it failed, was cancelled, or could not start (a
    /// write while another runs: that error is shown like a failure). A panic in the work is a failure too, never the
    /// end of the app (`threading::guarded`).
    pub fn run<T, F, Fut>(
        this: &Entity<Self>,
        text: impl Into<SharedString>,
        options: OperationOptions,
        completed_notice: Option<SharedString>,
        cx: &mut App,
        work: F,
    ) -> Task<Option<T>>
    where
        T: Send + 'static,
        F: FnOnce(OperationHandle) -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        let text = text.into();
        let started = this.update(cx, |tracker, cx| {
            let started = tracker.start(text.clone(), options, cx);
            if let Err(error) = &started {
                tracker.report_error(OperationError::from_error(error, Some(&text)), cx);
            }
            started
        });
        let Ok(handle) = started else { return Task::ready(None) };
        let id = handle.id();
        let job = cx.background_spawn(crate::threading::guarded(handle.job(work(handle.clone()))));
        let this = this.downgrade();
        cx.spawn(async move |cx| {
            let result = job.await;
            this.update(cx, |tracker, cx| tracker.finish(id, &result, completed_notice, cx)).ok()?;
            result.ok()
        })
    }

    /// Cancels the current operation if it offers Cancel. Acknowledged synchronously (text "Cancelling…").
    pub fn cancel(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.current else { return false };
        let Some(operation) = self.running.iter_mut().find(|o| o.id == id) else { return false };
        if !operation.can_cancel() {
            return false;
        }
        operation.state = OperationState::Cancelling;
        operation.text = "Cancelling…".into();
        operation.cancel_now();
        self.raise_state(cx);
        true
    }

    /// Cancels the operation `id` if it offers Cancel (C#: `Operation.RequestCancel`; the close guard cancels every
    /// cancellable operation). Acknowledged synchronously (text "Cancelling…").
    pub fn request_cancel(&mut self, id: OperationId, cx: &mut Context<Self>) -> bool {
        let Some(operation) = self.running.iter_mut().find(|o| o.id == id) else { return false };
        if !operation.can_cancel() {
            return false;
        }
        operation.state = OperationState::Cancelling;
        operation.text = "Cancelling…".into();
        operation.cancel_now();
        self.raise_state(cx);
        true
    }

    /// The window closes when the writes that run now have ended, and their texts say so; or it stays after all.
    pub fn set_closing(&mut self, closing: bool, cx: &mut Context<Self>) {
        for operation in self.running.iter_mut().filter(|operation| operation.options.exclusive) {
            operation.set_last(closing);
        }
        cx.notify();
    }

    pub fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        self.set_error(None);
        self.raise_state(cx);
    }

    /// Another number whenever an error or a notice came or went: who looks something up for the one that is shown now asks
    /// before [`Self::offer`] whether it still is.
    pub fn said(&self) -> u64 {
        self.said
    }

    /// What the person can do about the error, or about the notice, that is shown now: a button beside it (after a
    /// notice's own, at most two in all). It goes with it.
    pub fn offer(&mut self, action: NoticeAction, cx: &mut Context<Self>) {
        if self.error.is_some() {
            self.error_action = Some(action);
        } else if self.notice.is_some() {
            self.own_actions.truncate(1);
            self.own_actions.push(action);
            self.arrange_buttons();
        }
        self.raise_state(cx);
    }

    /// The button beside the error was pressed: the error goes, then the action runs.
    pub fn run_error_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.error_action.clone() else { return };
        self.dismiss_error(cx);
        (action.run)(window, cx);
    }

    fn set_error(&mut self, error: Option<OperationError>) {
        self.said += 1;
        self.error = error;
        self.error_action = None;
        self.error_is_quiet = false;
    }

    /// Reports an error that did not come from a tracked operation (a launch, a clipboard write).
    pub fn report_error(&mut self, error: OperationError, cx: &mut Context<Self>) {
        self.set_error(Some(error));
        self.raise_state(cx);
    }

    /// Shows `notice` with up to two quiet buttons after it.
    pub fn show_notice(&mut self, notice: Option<SharedString>, actions: Vec<NoticeAction>, cx: &mut Context<Self>) {
        self.set_notice(notice, actions);
        self.raise_state(cx);
    }

    /// Gives the notice `notice`, while it is the one shown, a short form for a row without room for it. The notice
    /// stays what the tooltip and a screen reader get.
    pub fn shorten_notice(&mut self, notice: &str, short: impl Into<SharedString>, cx: &mut Context<Self>) {
        if self.notice.as_ref().is_some_and(|shown| shown.as_ref() == notice) {
            self.notice_short = Some(short.into());
            self.raise_state(cx);
        }
    }

    /// What the last operation that ended and had said it downloads large files had said. For tests: a test's downloads run on
    /// its own thread, and nothing is seen of them until they are over.
    #[doc(hidden)]
    pub fn ended_downloads_for(&self) -> Option<Download> {
        self.ended_downloads_for
    }

    pub fn notice_short(&self) -> Option<&SharedString> {
        self.notice_short.as_ref()
    }

    /// The button that stays until it is taken away with None. A notice with two buttons of its own hides it.
    pub fn set_standing_action(&mut self, action: Option<NoticeAction>, cx: &mut Context<Self>) {
        self.standing_action = action;
        self.arrange_buttons();
        self.raise_state(cx);
    }

    /// A notice button was pressed: the notice goes, then the action runs. Ignored once the notice was replaced
    /// (`label` no longer among the shown buttons).
    pub fn run_notice_action(&mut self, label: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.notice_actions.iter().find(|a| a.label == label).cloned() else { return };
        self.set_notice(None, Vec::new());
        self.raise_state(cx);
        (action.run)(window, cx);
    }

    fn set_notice(&mut self, notice: Option<SharedString>, actions: Vec<NoticeAction>) {
        self.said += 1;
        assert!(actions.len() <= 2, "A notice has at most two buttons.");
        self.own_actions = if notice.is_none() { Vec::new() } else { actions };
        self.notice = notice;
        self.notice_short = None;
        self.arrange_buttons();
    }

    fn arrange_buttons(&mut self) {
        self.notice_actions = self.own_actions.clone();
        if let Some(standing) = &self.standing_action
            && self.notice_actions.len() < 2
            && self.notice_actions.iter().all(|action| action.label != standing.label)
        {
            self.notice_actions.push(standing.clone());
        }
    }

    fn end(
        &mut self,
        id: OperationId,
        state: OperationState,
        notice: Option<SharedString>,
        error: Option<OperationError>,
        actions: Vec<NoticeAction>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.running.iter().position(|o| o.id == id) else { return };
        let mut operation = self.running.remove(index);
        operation.state = state;
        if operation.options.exclusive {
            cx.emit(OperationEvent::WriteEnded { id, state });
        }
        let said = *operation.shared.downloads_for.lock().unwrap();
        self.ended_downloads_for = said.or(self.ended_downloads_for);
        if let Some(error) = error {
            self.set_error(Some(error));
        } else if notice.is_some() && !operation.options.background {
            self.set_notice(notice, actions);
        }
        if self.current == Some(id) {
            let next = self.foremost();
            self.current = next;
            match next.and_then(|id| self.get(id)).map(|o| o.started) {
                None => {
                    self.reveal = Task::ready(());
                    self.progress_visible = false;
                }
                Some(started) => {
                    // The operation underneath keeps its own clock: visible at once if it has already run 150 ms.
                    self.progress_visible = cx.background_executor().now().duration_since(started) >= PROGRESS_DELAY;
                    if !self.progress_visible {
                        self.schedule_reveal(next.unwrap(), cx);
                    }
                }
            }
        }
        self.raise_state(cx);
    }

    fn schedule_reveal(&mut self, id: OperationId, cx: &mut Context<Self>) {
        let Some(started) = self.get(id).map(|o| o.started) else { return };
        let elapsed = cx.background_executor().now().duration_since(started);
        if elapsed >= PROGRESS_DELAY {
            self.progress_visible = true;
            self.reveal = Task::ready(());
            return;
        }
        let remaining = PROGRESS_DELAY - elapsed;
        self.reveal = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(remaining).await;
            let _ = this.update(cx, |tracker, cx| {
                if tracker.current == Some(id) && tracker.get(id).is_some_and(Operation::is_running) {
                    tracker.progress_visible = true;
                    cx.notify();
                }
            });
        });
    }

    fn raise_state(&mut self, cx: &mut Context<Self>) {
        cx.emit(OperationEvent::StateChanged { writing: self.is_writing() });
        cx.notify();
    }
}

#[cfg(test)]
mod tests;
