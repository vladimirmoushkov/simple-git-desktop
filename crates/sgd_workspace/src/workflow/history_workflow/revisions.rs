//! The commit-message read of `Workflow/HistoryWorkflow.cs` (`ReadMessagesAsync`), a child module of
//! `history_workflow`.
//!
//! Reads full commit messages under a cancellable revision read ("Reading commit messages…"). While it runs, undo and
//! squash wait (`is_reading_revisions`). A newer read replaces the older one.

use gpui::{AppContext as _, Context, Task};
use sgd_core::{Cancel, Commit};

use super::{HistoryWorkflow, RevisionRead};
use crate::dialogs::cancel_off_ui;
use crate::operations::OperationOptions;

impl HistoryWorkflow {
    /// Resolves to the messages, or `None` when the read was cancelled, superseded or failed (a failure is reported in
    /// the status row), or the checkout changed meanwhile.
    pub fn read_messages(&mut self, commits: &[Commit], cx: &mut Context<Self>) -> Task<Option<Vec<String>>> {
        let Some(session) = self.session.clone() else { return Task::ready(None) };
        if commits.is_empty() {
            return Task::ready(None);
        }
        self.cancel_revision_read(cx);
        self.revision_generation += 1;
        let generation = self.revision_generation;
        self.set_reading_revisions(true, cx);
        let operation = self
            .operations
            .update(cx, |tracker, cx| tracker.start("Reading commit messages…", OperationOptions::READ, cx))
            .ok();
        let cancel = operation.as_ref().map_or_else(Cancel::new, |operation| operation.cancel().clone());
        let operation_id = operation.as_ref().map(|operation| operation.id());
        let ids: Vec<String> = commits.iter().map(|commit| commit.id.clone()).collect();
        let (sender, receiver) = futures::channel::oneshot::channel();
        let (git, location) = (session.git.clone(), session.location.clone());
        let read_cancel = cancel.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(crate::threading::guarded_read(async move {
                    git.read_messages(&location, &ids, &read_cancel)
                }))
                .await;
            crate::latency::draw_main_soon();
            let outcome = this
                .update(cx, |this, cx| {
                    if generation != this.revision_generation {
                        return None;
                    }
                    this.revision = None;
                    let same_checkout =
                        this.session.as_ref().is_some_and(|current| current.location == session.location);
                    this.set_reading_revisions(false, cx);
                    if let Some(id) = operation_id {
                        if same_checkout {
                            this.operations.update(cx, |tracker, cx| {
                                tracker.finish(id, &result, None, cx);
                            });
                        } else {
                            this.operations.update(cx, |tracker, cx| tracker.cancelled(id, cx));
                        }
                    }
                    if same_checkout { result.ok() } else { None }
                })
                .ok()
                .flatten();
            let _ = sender.send(outcome);
        });
        self.revision = Some(RevisionRead { cancel, operation, _task: task });
        cx.spawn(async move |_, _| receiver.await.ok().flatten())
    }

    /// Ends the running read of messages as cancelled (a newer one starts, or the checkout closes).
    pub(super) fn cancel_revision_read(&mut self, cx: &mut Context<Self>) {
        self.revision_generation += 1;
        let Some(read) = self.revision.take() else { return };
        cancel_off_ui(read.cancel.clone(), cx);
        if let Some(operation) = &read.operation {
            self.operations.update(cx, |tracker, cx| tracker.cancelled(operation.id(), cx));
        }
        self.is_reading_revisions = false;
    }

    fn set_reading_revisions(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.is_reading_revisions != value {
            self.is_reading_revisions = value;
            self.refresh_eligibility(cx);
            cx.notify();
        }
    }
}
