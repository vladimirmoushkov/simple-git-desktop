//! In-window dialogs, without rendering. Port of `Dialogs/DialogViewModel.cs`, `DialogService.cs` and
//! `StandardDialogs.cs`; `form` ports `FormDialog.cs`.
//!
//! A dialog is a GPUI entity whose type implements `DialogModel`: it embeds a `DialogState` (title, buttons, busy,
//! error, the read behind it) and may validate on accept. `DialogService` shows one at a time (others wait, or
//! cover the open one) and hands back a `Completion` that resolves to whether the dialog was accepted. The app's
//! dialog host renders `DialogService::current` by downcasting it to the dialog types it knows (C#: the
//! DataTemplates in `SettingsDialogViews.cs`), maps Esc to `cancel` and Enter to `activate_default`.
//!
//! Dialogs open in the same frame as their command: never await a Git read before showing one; open it with cached
//! data and read the rest with `DialogModel::load_behind` (AGENTS.md, "Rules for changes").

pub mod form;
mod service;
mod standard;

pub use form::{
    CheckField, ChoiceField, ChoiceItem, FieldId, FieldKind, Form, FormField, FormModel, PathField, PathPickMode,
    TextField,
};
pub use service::{Completion, DialogService, DialogServiceEvent};
pub use standard::{ConfirmationDialog, MessageDialog};

use crate::operations::PROGRESS_DELAY;
use futures::channel::oneshot;
use gpui::{
    AnyEntity, App, AppContext as _, Context, Entity, EntityId, EventEmitter, SharedString, Subscription, Task,
};
use sgd_core::{Cancel, is_cancelled};
use std::rc::Rc;

/// Which footer button Enter activates when focus is not in a multi-line field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogDefault {
    Primary,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogEvent {
    Closed,
}

/// The part every dialog shares. C#: the members of `DialogViewModel`.
pub struct DialogState {
    pub title: SharedString,
    pub subtitle: Option<SharedString>,
    pub primary_text: SharedString,
    /// `None`: no Cancel button.
    pub cancel_text: Option<SharedString>,
    /// A third button that also closes the dialog as accepted (`chose_secondary` tells which).
    pub secondary_text: Option<SharedString>,
    /// The primary action destroys something: it is never the default.
    pub destructive: bool,
    /// Cancel has the first focus and Enter runs it, without the primary button turning into a danger button (a
    /// question whose safe answer is No: an unknown SSH server, an untrusted certificate).
    pub initial_focus_cancel: bool,
    /// Logical pixels.
    pub width: f32,
    /// Shown in the dialog until the next accept.
    pub error: Option<String>,
    busy: bool,
    busy_text: Option<SharedString>,
    loading: bool,
    loading_text: Option<SharedString>,
    chose_secondary: bool,
    outcome: Option<bool>,
    waiters: Vec<oneshot::Sender<bool>>,
    accepting: Option<Cancel>,
    accept_task: Task<()>,
    load_generation: u64,
    load_cancel: Option<Cancel>,
    load_task: Task<()>,
    reveal_task: Task<()>,
}

impl DialogState {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            subtitle: None,
            primary_text: "OK".into(),
            cancel_text: Some("Cancel".into()),
            secondary_text: None,
            destructive: false,
            initial_focus_cancel: false,
            width: 440.0,
            error: None,
            busy: false,
            busy_text: None,
            loading: false,
            loading_text: None,
            chose_secondary: false,
            outcome: None,
            waiters: Vec::new(),
            accepting: None,
            accept_task: Task::ready(()),
            load_generation: 0,
            load_cancel: None,
            load_task: Task::ready(()),
            reveal_task: Task::ready(()),
        }
    }

    pub fn default_button(&self) -> DialogDefault {
        if (self.destructive || self.initial_focus_cancel) && self.cancel_text.is_some() {
            DialogDefault::Cancel
        } else {
            DialogDefault::Primary
        }
    }

    /// Adds a sentence found behind the open dialog after its subtitle; `None` adds nothing.
    pub fn add_to_subtitle<T: 'static>(&mut self, sentence: Option<String>, cx: &mut Context<T>) {
        if let Some(sentence) = sentence {
            let subtitle = self.subtitle.take().unwrap_or_default();
            self.subtitle = Some(format!("{subtitle} {sentence}").into());
            cx.notify();
        }
    }

    pub fn has_subtitle(&self) -> bool {
        self.subtitle.as_ref().is_some_and(|s| !s.is_empty())
    }

    pub fn has_cancel(&self) -> bool {
        self.cancel_text.is_some()
    }

    pub fn has_secondary(&self) -> bool {
        self.secondary_text.is_some()
    }

    pub fn has_error(&self) -> bool {
        self.error.as_ref().is_some_and(|e| !e.is_empty())
    }

    /// An accept is being validated (the buttons wait).
    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn busy_text(&self) -> Option<&SharedString> {
        self.busy_text.as_ref()
    }

    pub fn set_busy_text(&mut self, text: Option<SharedString>) {
        self.busy_text = text;
    }

    /// A read behind the dialog runs.
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// What the read behind the dialog is doing, once it has taken 150 ms.
    pub fn loading_text(&self) -> Option<&SharedString> {
        self.loading_text.as_ref()
    }

    /// A note in the footer once the read behind the dialog ended ("Full messages loaded; your edits are kept.").
    /// C#: the protected `LoadingText` setter.
    pub fn set_loading_text(&mut self, text: Option<SharedString>) {
        self.loading_text = text;
    }

    pub fn is_closed(&self) -> bool {
        self.outcome.is_some()
    }

    /// `Some(accepted)` once closed.
    pub fn outcome(&self) -> Option<bool> {
        self.outcome
    }

    pub fn chose_secondary(&self) -> bool {
        self.chose_secondary
    }
}

/// What `DialogModel::on_accepting` decided.
pub enum Accepting {
    /// Close as accepted now.
    Close,
    /// Stay open (set `DialogState::error` to say why).
    Stay,
    /// Validate off the UI thread: `Ok(true)` closes, `Ok(false)` stays, an error is shown in the dialog. The dialog
    /// is busy meanwhile; the token given to `on_accepting` is cancelled if the user cancels the dialog.
    Wait(Task<anyhow::Result<bool>>),
}

/// A dialog's model. C#: a subclass of `DialogViewModel`.
pub trait DialogModel: EventEmitter<DialogEvent> + Sized + 'static {
    fn dialog(&self) -> &DialogState;
    fn dialog_mut(&mut self) -> &mut DialogState;

    /// C#: `CanAccept`. Overrides keep the busy rule: `!self.dialog().is_busy() && …`.
    fn can_accept(&self, _cx: &App) -> bool {
        !self.dialog().is_busy()
    }

    /// Validates before closing. C#: `OnAcceptingAsync`.
    fn on_accepting(&mut self, _cancel: &Cancel, _cx: &mut Context<Self>) -> Accepting {
        Accepting::Close
    }

    /// Called once when the dialog closes, accepted or not.
    fn on_closed(&mut self, _accepted: bool, _cx: &mut Context<Self>) {}

    /// Reads data the open dialog needs behind it, so the dialog never waits for Git to open: `read` runs on a
    /// worker, and `apply` (or `failed`) gets the outcome on the UI thread while the dialog is still open. A newer
    /// load replaces this one and closing the dialog cancels it. Once the read has taken 150 ms, `text` shows as the
    /// loading text until it ends. The returned receiver completes when the outcome was handled or dropped.
    /// C#: `LoadBehindAsync`.
    fn load_behind<T, Fut>(
        &mut self,
        text: impl Into<SharedString>,
        read: impl FnOnce(Cancel) -> Fut,
        apply: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        failed: impl FnOnce(&mut Self, anyhow::Error, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<()>
    where
        T: Send + 'static,
        Fut: std::future::Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        let (handled, handled_receiver) = oneshot::channel();
        if self.dialog().is_closed() {
            let _ = handled.send(());
            return handled_receiver;
        }
        let cancel = Cancel::new();
        let generation = {
            let state = self.dialog_mut();
            state.load_generation += 1;
            if let Some(previous) = state.load_cancel.replace(cancel.clone()) {
                cancel_off_ui(previous, cx);
            }
            state.loading = true;
            state.loading_text = None;
            state.load_generation
        };
        let text = text.into();
        let reveal = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PROGRESS_DELAY).await;
            let _ = this.update(cx, |dialog, cx| {
                let state = dialog.dialog_mut();
                if state.load_generation == generation && state.loading {
                    state.loading_text = Some(text);
                    cx.notify();
                }
            });
        });
        let job = cx.background_spawn(crate::threading::guarded_read(read(cancel.clone())));
        let load = cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |dialog, cx| {
                let state = dialog.dialog_mut();
                if state.load_generation != generation || state.is_closed() {
                    return;
                }
                state.loading = false;
                state.loading_text = None;
                state.load_cancel = None;
                state.reveal_task = Task::ready(());
                match result {
                    Ok(value) => apply(dialog, value, cx),
                    Err(error) if is_cancelled(&error) && cancel.is_cancelled() => {}
                    Err(error) => failed(dialog, error, cx),
                }
                cx.notify();
            });
            let _ = handled.send(());
        });
        let state = self.dialog_mut();
        state.reveal_task = reveal;
        state.load_task = load;
        cx.notify();
        handled_receiver
    }
}

/// Cancelling may wait for what it stops; that work runs on a worker, not the UI thread (C#: `OffUiCancellation`).
pub(crate) fn cancel_off_ui<T>(token: Cancel, cx: &mut Context<T>) {
    // (a panic in it has nobody to tell: the guard only keeps the app)
    cx.background_spawn(crate::threading::caught(async move { token.cancel() })).detach();
}

fn close<D: DialogModel>(dialog: &mut D, accepted: bool, cx: &mut Context<D>) {
    let state = dialog.dialog_mut();
    if state.outcome.is_some() {
        return;
    }
    state.outcome = Some(accepted);
    // A read behind the dialog is no longer needed.
    state.load_generation += 1;
    if let Some(load) = state.load_cancel.take() {
        cancel_off_ui(load, cx);
    }
    state.load_task = Task::ready(());
    state.reveal_task = Task::ready(());
    state.loading = false;
    state.loading_text = None;
    dialog.on_closed(accepted, cx);
    for waiter in std::mem::take(&mut dialog.dialog_mut().waiters) {
        let _ = waiter.send(accepted);
    }
    cx.emit(DialogEvent::Closed);
    cx.notify();
}

/// The buttons, for a typed dialog entity. C#: `Accept`, `AcceptSecondary`, `Cancel`, `ActivateDefault`.
pub trait DialogActions {
    fn accept(&self, cx: &mut App);
    fn accept_secondary(&self, cx: &mut App);
    fn cancel(&self, cx: &mut App);
    fn activate_default(&self, cx: &mut App);
}

impl<D: DialogModel> DialogActions for Entity<D> {
    fn accept(&self, cx: &mut App) {
        self.update(cx, |dialog, cx| {
            if dialog.dialog().is_closed() || dialog.dialog().busy || !dialog.can_accept(cx) {
                return;
            }
            let cancel = Cancel::new();
            {
                let state = dialog.dialog_mut();
                state.error = None;
                state.accepting = Some(cancel.clone());
                state.busy = true;
            }
            match dialog.on_accepting(&cancel, cx) {
                Accepting::Close => {
                    dialog.dialog_mut().accepting = None;
                    close(dialog, true, cx);
                }
                Accepting::Stay => {
                    let state = dialog.dialog_mut();
                    state.accepting = None;
                    state.busy = false;
                }
                Accepting::Wait(validation) => {
                    dialog.dialog_mut().accept_task = cx.spawn(async move |this, cx| {
                        let result = validation.await;
                        let _ = this.update(cx, |dialog, cx| {
                            dialog.dialog_mut().accepting = None;
                            match result {
                                Ok(true) if !cancel.is_cancelled() => close(dialog, true, cx),
                                Ok(_) => {}
                                Err(error) if is_cancelled(&error) && cancel.is_cancelled() => {}
                                Err(error) => dialog.dialog_mut().error = Some(error.to_string()),
                            }
                            if !dialog.dialog().is_closed() {
                                dialog.dialog_mut().busy = false;
                            }
                            cx.notify();
                        });
                    });
                }
            }
            cx.notify();
        });
    }

    fn accept_secondary(&self, cx: &mut App) {
        self.update(cx, |dialog, cx| {
            let state = dialog.dialog_mut();
            if state.is_closed() || state.busy || !state.has_secondary() {
                return;
            }
            state.chose_secondary = true;
            close(dialog, true, cx);
        });
    }

    fn cancel(&self, cx: &mut App) {
        self.update(cx, |dialog, cx| {
            if let Some(accepting) = dialog.dialog_mut().accepting.take() {
                cancel_off_ui(accepting, cx);
            }
            close(dialog, false, cx);
        });
    }

    fn activate_default(&self, cx: &mut App) {
        if self.read(cx).dialog().default_button() == DialogDefault::Cancel {
            self.cancel(cx);
        } else {
            self.accept(cx);
        }
    }
}

trait ErasedDialog {
    fn entity(&self) -> AnyEntity;
    fn state<'a>(&self, cx: &'a App) -> &'a DialogState;
    fn can_accept(&self, cx: &App) -> bool;
    fn accept(&self, cx: &mut App);
    fn accept_secondary(&self, cx: &mut App);
    fn cancel(&self, cx: &mut App);
    fn activate_default(&self, cx: &mut App);
    fn wait(&self, waiter: oneshot::Sender<bool>, cx: &mut App);
    fn subscribe_closed(&self, cx: &mut Context<DialogService>) -> Subscription;
}

struct Typed<D: DialogModel>(Entity<D>);

impl<D: DialogModel> ErasedDialog for Typed<D> {
    fn entity(&self) -> AnyEntity {
        self.0.clone().into_any()
    }

    fn state<'a>(&self, cx: &'a App) -> &'a DialogState {
        self.0.read(cx).dialog()
    }

    fn can_accept(&self, cx: &App) -> bool {
        self.0.read(cx).can_accept(cx)
    }

    fn accept(&self, cx: &mut App) {
        self.0.accept(cx)
    }

    fn accept_secondary(&self, cx: &mut App) {
        self.0.accept_secondary(cx)
    }

    fn cancel(&self, cx: &mut App) {
        DialogActions::cancel(&self.0, cx)
    }

    fn activate_default(&self, cx: &mut App) {
        self.0.activate_default(cx)
    }

    fn wait(&self, waiter: oneshot::Sender<bool>, cx: &mut App) {
        self.0.update(cx, |dialog, _| match dialog.dialog().outcome {
            Some(accepted) => {
                let _ = waiter.send(accepted);
            }
            None => dialog.dialog_mut().waiters.push(waiter),
        });
    }

    fn subscribe_closed(&self, cx: &mut Context<DialogService>) -> Subscription {
        cx.subscribe(&self.0, |service, entity, _: &DialogEvent, cx| service.closed(entity.entity_id(), cx))
    }
}

/// A dialog of any type, as the service and the host hold it.
#[derive(Clone)]
pub struct AnyDialog(Rc<dyn ErasedDialog>);

impl AnyDialog {
    pub fn new<D: DialogModel>(dialog: Entity<D>) -> Self {
        Self(Rc::new(Typed(dialog)))
    }

    pub fn entity(&self) -> AnyEntity {
        self.0.entity()
    }

    pub fn entity_id(&self) -> EntityId {
        self.0.entity().entity_id()
    }

    /// The typed dialog, if it is a `D` (the host picks the view this way).
    pub fn downcast<D: DialogModel>(&self) -> Option<Entity<D>> {
        self.0.entity().downcast::<D>().ok()
    }

    pub fn state<'a>(&self, cx: &'a App) -> &'a DialogState {
        self.0.state(cx)
    }

    pub fn can_accept(&self, cx: &App) -> bool {
        self.0.can_accept(cx)
    }

    pub fn accept(&self, cx: &mut App) {
        self.0.accept(cx)
    }

    pub fn accept_secondary(&self, cx: &mut App) {
        self.0.accept_secondary(cx)
    }

    pub fn cancel(&self, cx: &mut App) {
        self.0.cancel(cx)
    }

    pub fn activate_default(&self, cx: &mut App) {
        self.0.activate_default(cx)
    }

    fn wait(&self, cx: &mut App) -> Completion {
        let (sender, receiver) = oneshot::channel();
        self.0.wait(sender, cx);
        Completion::new(receiver)
    }

    fn is_closed(&self, cx: &App) -> bool {
        self.0.state(cx).is_closed()
    }
}

#[cfg(test)]
mod tests;
