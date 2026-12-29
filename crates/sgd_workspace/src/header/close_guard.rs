//! Port of `Header/CloseGuard.cs`: one rule for closing the window while Git works (inconsistency 20; R32 refused to
//! close even after "Run in background").
//!
//! Git work always runs in the background of an interactive window. Closing never abandons a write half-way and never
//! traps the user. It goes by the kind of the work: reads and transfers (fetch, the network phase of a pull, clone, a push
//! that has sent nothing) are cancelled at once. Every write to the person's files here (commit, stage, stash, switch,
//! merge, cherry-pick, the fast-forward of a pull, worktree changes) finishes first, with the status row saying that the
//! window closes afterwards; the window stays usable meanwhile. That holds for the ones that offer Cancel too: who presses
//! Close after Commit takes the commit for made. Cancel is still there, for a hook that hangs.
//!
//! The window goes only when all went well. After an error, after a Cancel of the person's own, and with a question that
//! came at the end of the write, it stays, and the close is forgotten.
//!
//! Deviation: the close action is a `FnOnce(&mut App)` (the window host's), run by `cx.defer` a moment after the last
//! write (C#: `IUiDispatcher.Post`): what follows a write runs then, and may start another one.

use std::time::Duration;

use gpui::{App, Context, Entity, EntityId, Task};

use crate::dialogs::DialogService;
use crate::operations::{CLOSING_SUFFIX, OperationEvent, OperationId, OperationState, OperationTracker};

/// What the window runs to close itself.
pub type CloseAction = Box<dyn FnOnce(&mut App)>;

/// Something else than a write that the window has to wait for.
type Unfinished = Box<dyn Fn(&App) -> bool>;

/// C#: `CloseGuard`.
pub struct CloseGuard {
    operations: Entity<OperationTracker>,
    dialogs: Option<Entity<DialogService>>,
    unfinished: Option<Unfinished>,
    pending: Option<Pending>,
    _subscription: gpui::Subscription,
}

/// A close that waits.
struct Pending {
    close: CloseAction,
    /// What the guard cancelled itself, and what the person had cancelled before: the window goes when they have ended.
    cancelled: Vec<OperationId>,
    /// The question that was open when the person closed the window. Another one keeps it.
    question: Option<EntityId>,
    /// No write runs any more, and the window goes in a moment.
    going: Option<Task<()>>,
}

impl CloseGuard {
    pub const CLOSING_SUFFIX: &'static str = CLOSING_SUFFIX;
    pub const CLOSING_NOTICE: &'static str = "The window closes when the running Git operation finishes.";
    /// How long after the last write the window goes.
    const MOMENT: Duration = Duration::from_millis(100);

    pub fn new(
        operations: Entity<OperationTracker>,
        dialogs: Option<Entity<DialogService>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.subscribe(&operations, |this, _, event: &OperationEvent, cx| match *event {
            OperationEvent::WriteEnded { id, state } => this.write_ended(id, state, cx),
            OperationEvent::StateChanged { writing } => this.writes_changed(writing, cx),
        });
        Self { operations, dialogs, unfinished: None, pending: None, _subscription: subscription }
    }

    /// The window also waits while `unfinished` says so (the composer, until the message of a finished commit is gone from
    /// the box: it would come back at the next start and be committed twice).
    pub fn wait_also(&mut self, unfinished: impl Fn(&App) -> bool + 'static) {
        self.unfinished = Some(Box::new(unfinished));
    }

    /// A close was requested and waits for a running write.
    pub fn is_close_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// The user asked to close. Returns true when the window may close now; otherwise cancels what ends with the window
    /// and calls `close` once no write is running.
    pub fn request_close(this: &Entity<Self>, close: CloseAction, cx: &mut App) -> bool {
        this.update(cx, |guard, cx| {
            let writing = guard.operations.read(cx).is_writing();
            if !writing && !guard.is_unfinished(cx) {
                guard.cancel_what_ends(cx);
                guard.pending = None;
                return true;
            }
            let question = guard.question(cx);
            let running = guard.operations.read(cx).running().iter();
            let ending = running.filter(|operation| operation.state() == OperationState::Cancelling);
            let ending: Vec<_> = ending.map(|operation| operation.id()).collect();
            match &mut guard.pending {
                // (asked twice: the same close, and a question or a Cancel that came meanwhile was seen)
                Some(pending) => {
                    (pending.close, pending.question) = (close, question);
                    pending.cancelled.extend(ending);
                }
                None => guard.pending = Some(Pending { close, cancelled: ending, question, going: None }),
            }
            guard.announce(cx);
            if !writing {
                guard.writes_changed(false, cx);
            }
            false
        })
    }

    fn is_unfinished(&self, cx: &App) -> bool {
        self.unfinished.as_ref().is_some_and(|unfinished| unfinished(cx))
    }

    fn question(&self, cx: &App) -> Option<EntityId> {
        self.dialogs.as_ref().and_then(|dialogs| dialogs.read(cx).current().map(|dialog| dialog.entity_id()))
    }

    /// Cancels what ends with the window and lets the rows of the rest say that it closes after them.
    fn announce(&mut self, cx: &mut Context<Self>) {
        let cancelled = self.cancel_what_ends(cx);
        if let Some(pending) = &mut self.pending {
            pending.cancelled.extend(cancelled);
        }
        self.operations.update(cx, |tracker, cx| {
            tracker.set_closing(true, cx);
            tracker.show_notice(Some(Self::CLOSING_NOTICE.into()), Vec::new(), cx);
        });
    }

    fn cancel_what_ends(&self, cx: &mut Context<Self>) -> Vec<OperationId> {
        self.operations.update(cx, |tracker, cx| {
            let ends = tracker.running().iter().filter(|operation| operation.ends_with_the_window());
            let ends: Vec<_> = ends.map(|operation| operation.id()).collect();
            ends.into_iter().filter(|id| tracker.request_cancel(*id, cx)).collect()
        })
    }

    /// An error, or a Cancel of the person's own, is not closed over.
    fn write_ended(&mut self, id: OperationId, state: OperationState, cx: &mut Context<Self>) {
        let Some(pending) = &self.pending else { return };
        let went_well = match state {
            OperationState::Failed => false,
            OperationState::Cancelled => pending.cancelled.contains(&id),
            _ => true,
        };
        if !went_well {
            self.stay(cx);
        }
    }

    fn writes_changed(&mut self, writing: bool, cx: &mut Context<Self>) {
        let Some(pending) = &mut self.pending else {
            return;
        };
        if writing {
            // what follows a write started another one: the window waits for that too
            if pending.going.take().is_some() {
                self.announce(cx);
            }
        } else if pending.going.is_none() {
            pending.going = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Self::MOMENT).await;
                    if this.update(cx, |this, cx| this.go(cx)).unwrap_or(true) {
                        return;
                    }
                }
            }));
        }
    }

    /// Closes the window, or forgets the close; false when something is still unfinished.
    fn go(&mut self, cx: &mut Context<Self>) -> bool {
        if self.operations.read(cx).is_writing() || self.is_unfinished(cx) {
            return false;
        }
        let question = self.question(cx);
        let has_error = self.operations.read(cx).has_error();
        match &self.pending {
            None => {}
            Some(pending) if has_error || question.is_some() && question != pending.question => self.stay(cx),
            Some(_) => {
                if let Some(pending) = self.pending.take() {
                    cx.defer(move |cx| (pending.close)(cx));
                }
            }
        }
        true
    }

    fn stay(&mut self, cx: &mut Context<Self>) {
        self.pending = None;
        self.operations.update(cx, |tracker, cx| {
            tracker.set_closing(false, cx);
            if tracker.notice().is_some_and(|notice| notice == Self::CLOSING_NOTICE) {
                tracker.show_notice(None, Vec::new(), cx);
            }
        });
    }
}
