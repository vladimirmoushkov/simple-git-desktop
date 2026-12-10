//! Port of `Dialogs/DialogService.cs`: one dialog at a time; others wait in a queue or cover the open one.

use super::{AnyDialog, ConfirmationDialog, DialogModel, MessageDialog};
use futures::channel::oneshot;
use gpui::{AppContext as _, Context, Entity, EntityId, EventEmitter, SharedString, Subscription};
use std::collections::VecDeque;
use std::pin::Pin;
use std::task::Poll;

/// Resolves to whether the dialog was accepted (`false` if it was dropped unclosed).
pub struct Completion(oneshot::Receiver<bool>);

impl Completion {
    pub(super) fn new(receiver: oneshot::Receiver<bool>) -> Self {
        Self(receiver)
    }
}

impl std::future::Future for Completion {
    type Output = bool;

    fn poll(mut self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<bool> {
        Pin::new(&mut self.0).poll(cx).map(|result| result.unwrap_or(false))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogServiceEvent {
    /// A dialog opened or closed (commands re-evaluate; the host moves focus).
    Changed,
}

/// Shows dialogs one at a time: a dialog requested while another is open waits in a queue. The app's dialog host
/// renders `current`. UI thread.
#[derive(Default)]
pub struct DialogService {
    current: Option<AnyDialog>,
    queue: VecDeque<AnyDialog>,
    covered: Vec<AnyDialog>,
    subscriptions: Vec<(EntityId, Subscription)>,
}

impl EventEmitter<DialogServiceEvent> for DialogService {}

impl DialogService {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn current(&self) -> Option<&AnyDialog> {
        self.current.as_ref()
    }

    pub fn is_open(&self) -> bool {
        self.current.is_some()
    }

    /// Dialogs waiting behind the open one.
    pub fn pending(&self) -> usize {
        self.queue.len()
    }

    /// The dialogs under `current`, nearest first.
    pub fn covered(&self) -> impl Iterator<Item = &AnyDialog> {
        self.covered.iter().rev()
    }

    /// Shows the dialog (now, or after the ones before it); the completion resolves to whether it was accepted.
    pub fn show<D: DialogModel>(&mut self, dialog: Entity<D>, cx: &mut Context<Self>) -> Completion {
        let dialog = AnyDialog::new(dialog);
        let completion = dialog.wait(cx);
        if self.current.is_none() {
            self.open(dialog, cx);
        } else {
            self.queue.push_back(dialog);
        }
        completion
    }

    /// Shows a dialog on top of the open one (a confirmation it asks for, or a sub-dialog such as "Edit
    /// identities…"), instead of queueing it behind. The covered dialog stays open and comes back when this one
    /// closes. With no dialog open it is the same as `show`.
    pub fn show_over<D: DialogModel>(&mut self, dialog: Entity<D>, cx: &mut Context<Self>) -> Completion {
        match self.current.clone() {
            Some(current) if !current.is_closed(cx) => {
                let dialog = AnyDialog::new(dialog);
                let completion = dialog.wait(cx);
                self.covered.push(current);
                self.open(dialog, cx);
                completion
            }
            _ => self.show(dialog, cx),
        }
    }

    /// Asks for confirmation naming the exact target. Destructive actions are never the default.
    pub fn confirm(
        &mut self,
        title: impl Into<SharedString>,
        message: impl Into<SharedString>,
        target: Option<SharedString>,
        primary_text: impl Into<SharedString>,
        destructive: bool,
        cx: &mut Context<Self>,
    ) -> Completion {
        let dialog = cx.new(|_| ConfirmationDialog::new(title, message, target, primary_text, destructive));
        self.show(dialog, cx)
    }

    /// A confirmation over the open dialog (see `show_over`).
    pub fn confirm_over(
        &mut self,
        title: impl Into<SharedString>,
        message: impl Into<SharedString>,
        target: Option<SharedString>,
        primary_text: impl Into<SharedString>,
        destructive: bool,
        cx: &mut Context<Self>,
    ) -> Completion {
        let dialog = cx.new(|_| ConfirmationDialog::new(title, message, target, primary_text, destructive));
        self.show_over(dialog, cx)
    }

    pub fn show_message(
        &mut self,
        title: impl Into<SharedString>,
        message: impl Into<SharedString>,
        details: Option<&str>,
        is_error: bool,
        cx: &mut Context<Self>,
    ) -> Completion {
        let dialog = cx.new(|_| MessageDialog::new(title, message, details, is_error));
        self.show(dialog, cx)
    }

    fn open(&mut self, dialog: AnyDialog, cx: &mut Context<Self>) {
        let subscription = dialog.0.subscribe_closed(cx);
        self.subscriptions.push((dialog.entity_id(), subscription));
        self.current = Some(dialog);
        cx.emit(DialogServiceEvent::Changed);
        cx.notify();
    }

    pub(super) fn closed(&mut self, id: EntityId, cx: &mut Context<Self>) {
        self.subscriptions.retain(|(subscribed, _)| *subscribed != id);
        if self.current.as_ref().map(AnyDialog::entity_id) != Some(id) {
            return;
        }
        // A dialog shown over another: the covered one returns (unless it was closed meanwhile).
        while let Some(covered) = self.covered.pop() {
            if covered.is_closed(cx) {
                continue;
            }
            self.current = Some(covered);
            cx.emit(DialogServiceEvent::Changed);
            cx.notify();
            return;
        }
        // Skip dialogs that were cancelled while they waited.
        while let Some(next) = self.queue.pop_front() {
            if next.is_closed(cx) {
                continue;
            }
            self.open(next, cx);
            return;
        }
        self.current = None;
        cx.emit(DialogServiceEvent::Changed);
        cx.notify();
    }
}
