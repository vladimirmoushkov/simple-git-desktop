//! Port of `Header/CloseGuard.cs`: one rule for closing the window while Git works (inconsistency 20; R32 refused to
//! close even after "Run in background").
//!
//! Git work always runs in the background of an interactive window. Closing never abandons a Git write half-way and
//! never traps the user: work that can be cancelled (fetch, the network phase of a pull, clone, reads) is cancelled at
//! once, and the window closes by itself as soon as no Git write is running. Work that must finish (commit, switch,
//! merge, the fast-forward of a pull, push, worktree changes) finishes first, with the status row saying the window
//! closes afterwards; the window stays usable meanwhile.
//!
//! Deviation: the close action is a `FnOnce(&mut App)` (the window host's), run by `cx.defer` once no write runs
//! (C#: `IUiDispatcher.Post`).

use gpui::{App, Context, Entity};

use crate::operations::{OperationEvent, OperationTracker};

/// What the window runs to close itself.
pub type CloseAction = Box<dyn FnOnce(&mut App)>;

/// C#: `CloseGuard`.
pub struct CloseGuard {
    operations: Entity<OperationTracker>,
    close: Option<CloseAction>,
    _subscription: gpui::Subscription,
}

impl CloseGuard {
    pub const CLOSING_SUFFIX: &'static str = " · closing when done";
    pub const CLOSING_NOTICE: &'static str = "The window closes when the running Git operation finishes.";

    pub fn new(operations: Entity<OperationTracker>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&operations, |this, _, event: &OperationEvent, cx| {
            let OperationEvent::StateChanged { writing } = *event;
            if this.close.is_none() || writing {
                return;
            }
            if let Some(close) = this.close.take() {
                cx.defer(move |cx| close(cx));
            }
        });
        Self { operations, close: None, _subscription: subscription }
    }

    /// A close was requested and waits for a running write.
    pub fn is_close_pending(&self) -> bool {
        self.close.is_some()
    }

    /// The user asked to close. Returns true when the window may close now; otherwise cancels what can be cancelled
    /// and calls `close` once no write is running.
    pub fn request_close(this: &Entity<Self>, close: CloseAction, cx: &mut App) -> bool {
        let operations = this.read(cx).operations.clone();
        if !operations.read(cx).is_writing() {
            Self::cancel_reads(&operations, cx);
            return true;
        }
        this.update(cx, |guard, _| guard.close = Some(close));
        let running: Vec<_> = operations
            .read(cx)
            .running()
            .iter()
            .map(|operation| (operation.id(), operation.can_cancel(), operation.options(), operation.text().clone()))
            .collect();
        operations.update(cx, |tracker, cx| {
            for (id, can_cancel, options, text) in running {
                if can_cancel {
                    tracker.request_cancel(id, cx);
                } else if options.exclusive && !text.ends_with(Self::CLOSING_SUFFIX) {
                    tracker.report(id, Some(&format!("{text}{}", Self::CLOSING_SUFFIX)), None, cx);
                }
            }
            tracker.show_notice(Some(Self::CLOSING_NOTICE.into()), Vec::new(), cx);
        });
        false
    }

    fn cancel_reads(operations: &Entity<OperationTracker>, cx: &mut App) {
        let ids: Vec<_> =
            operations.read(cx).running().iter().filter(|operation| operation.can_cancel()).map(|o| o.id()).collect();
        operations.update(cx, |tracker, cx| {
            for id in ids {
                tracker.request_cancel(id, cx);
            }
        });
    }
}
