//! Port of `Settings/IdentitiesDialog.cs`: the commit identities manager (R32's `AuthorIdentitiesWindow`) and its
//! "Add identity" / "Edit identity" form.
//!
//! - Opened from the command ("Edit identities…"), `IdentitiesDialog` is its own unit: Save writes the profiles and
//!   remaps the default and repository identities; Cancel discards everything.
//! - Opened from Settings or Repository settings (`deferred`), its button reads "Done" and the edits stay with that
//!   dialog, written only when it is saved (inconsistency 15): the parent reads `editor` out of the closed dialog.
//!
//! The actions that show another dialog (`add`, `edit`, `remove`) take the dialog's entity, not `&mut self`: showing
//! a dialog over this one reads this one's state, which must not be borrowed meanwhile.

use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Task};
use sgd_core::Cancel;

use super::{DetectedIdentity, GitIdentity, IdentityEditor, SettingsHost};
use crate::dialogs::form::{self, FieldId, Form, FormModel, TextField};
use crate::dialogs::{Accepting, DialogEvent, DialogModel, DialogState};

/// C#: `IdentitiesDialog`.
pub struct IdentitiesDialog {
    state: DialogState,
    host: SettingsHost,
    deferred: bool,
    pub editor: IdentityEditor,
    offer_task: Task<()>,
}

impl IdentitiesDialog {
    pub fn new(host: SettingsHost, editor: IdentityEditor, deferred: bool) -> Self {
        let mut state = DialogState::new("Commit identities");
        state.width = 520.0;
        state.primary_text = if deferred { "Done" } else { "Save" }.into();
        state.subtitle = Some(
            if deferred {
                "Profiles you can choose as the default or for a repository. Changes are saved with the settings."
            } else {
                "Profiles you can choose as the default or for a repository."
            }
            .into(),
        );
        Self { state, host, deferred, editor, offer_task: Task::ready(()) }
    }

    pub fn is_deferred(&self) -> bool {
        self.deferred
    }

    /// Adds the Git global identity to the manager's suggestions when its read completes (the dialog is already
    /// open). C#: `SettingsFeature.OfferGlobalIdentityAsync`.
    pub fn offer_global_identity(&mut self, cx: &mut Context<Self>) {
        let read = self.host.global_identity(cx);
        self.offer_task = cx.spawn(async move |this, cx| {
            if let Some(global) = read.await {
                let _ = this.update(cx, |dialog, cx| {
                    dialog
                        .editor
                        .offer(DetectedIdentity { identity: global, source: "Git global configuration".into() });
                    cx.notify();
                });
            }
        });
    }

    /// Shows the "Add identity" form over this dialog; an accepted form adds the profile.
    pub fn add(this: &Entity<Self>, cx: &mut App) -> Task<()> {
        let (host, editor) = this.read_with(cx, |dialog, _| (dialog.host.clone(), dialog.editor.clone()));
        let form = cx.new(|_| IdentityFormDialog::new(editor, None));
        let completion = host.dialogs.update(cx, |dialogs, cx| dialogs.show_over(form.clone(), cx));
        let this = this.clone();
        cx.spawn(async move |cx| {
            if completion.await {
                let result = form.read_with(cx, |form, cx| form.result(cx));
                this.update(cx, |dialog, cx| {
                    let _ = dialog.editor.add(&result);
                    cx.notify();
                });
            }
        })
    }

    /// Shows the "Edit identity" form for the entry (the selected one when `None`).
    pub fn edit(this: &Entity<Self>, entry: Option<usize>, cx: &mut App) -> Task<()> {
        let (host, editor) = this.read_with(cx, |dialog, _| (dialog.host.clone(), dialog.editor.clone()));
        let Some(index) = entry.or(editor.selected()).filter(|index| *index < editor.entries().len()) else {
            return Task::ready(());
        };
        let form = cx.new(|_| IdentityFormDialog::new(editor, Some(index)));
        let completion = host.dialogs.update(cx, |dialogs, cx| dialogs.show_over(form.clone(), cx));
        let this = this.clone();
        cx.spawn(async move |cx| {
            if completion.await {
                let result = form.read_with(cx, |form, cx| form.result(cx));
                this.update(cx, |dialog, cx| {
                    let _ = dialog.editor.replace(index, &result);
                    cx.notify();
                });
            }
        })
    }

    /// Asks for confirmation naming the identity (Enter keeps it), then removes it.
    pub fn remove(this: &Entity<Self>, entry: Option<usize>, cx: &mut App) -> Task<()> {
        let (host, caption, index) = this.read_with(cx, |dialog, _| {
            let index = entry.or(dialog.editor.selected()).filter(|index| *index < dialog.editor.entries().len());
            (dialog.host.clone(), index.map(|index| dialog.editor.entries()[index].caption()), index)
        });
        let (Some(index), Some(caption)) = (index, caption) else { return Task::ready(()) };
        let confirmed = host.dialogs.update(cx, |dialogs, cx| {
            dialogs.confirm_over(
                "Remove identity?",
                "Any selection using this profile returns to the automatic Git identity.",
                Some(caption.into()),
                "Remove",
                true,
                cx,
            )
        });
        let this = this.clone();
        cx.spawn(async move |cx| {
            if confirmed.await {
                this.update(cx, |dialog, cx| {
                    dialog.editor.remove(index);
                    cx.notify();
                });
            }
        })
    }

    pub fn add_suggestion(&mut self, suggestion: &DetectedIdentity, cx: &mut Context<Self>) {
        self.editor.add_suggestion(suggestion);
        cx.notify();
    }

    pub fn select(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        self.editor.select(index);
        cx.notify();
    }
}

impl EventEmitter<DialogEvent> for IdentitiesDialog {}

impl DialogModel for IdentitiesDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn on_accepting(&mut self, _cancel: &Cancel, cx: &mut Context<Self>) -> Accepting {
        if !self.deferred && self.editor.is_dirty() {
            let editor = self.editor.clone();
            self.host.settings.update(cx, |store, cx| store.update_in(cx, |settings| editor.apply_to(settings)));
            self.host.operations.update(cx, |operations, cx| {
                operations.show_notice(Some("Commit identities saved".into()), Vec::new(), cx)
            });
        }
        Accepting::Close
    }
}

/// "Add identity" / "Edit identity": Name and Email, both required, duplicates rejected. C#: `IdentityFormDialog`.
pub struct IdentityFormDialog {
    state: DialogState,
    form: Form,
    editor: IdentityEditor,
    editing: Option<usize>,
    name: FieldId,
    email: FieldId,
}

impl IdentityFormDialog {
    /// `editor` is the profiles as they are now (the duplicate check); `editing` the entry being edited, if any.
    pub fn new(editor: IdentityEditor, editing: Option<usize>) -> Self {
        let current = editing.and_then(|index| editor.entries().get(index));
        let mut state = DialogState::new(if editing.is_none() { "Add identity" } else { "Edit identity" });
        state.primary_text = if editing.is_none() { "Add" } else { "Apply" }.into();
        state.width = 420.0;
        let mut form = Form::new();
        let name = form.add(
            TextField::new("Name").text(current.map_or("", |entry| entry.name())).placeholder("Alex Morgan").required(),
        );
        let email = form.add(
            TextField::new("Email")
                .text(current.map_or("", |entry| entry.email()))
                .placeholder("alex@example.com")
                .required(),
        );
        Self { state, form, editor, editing, name, email }
    }

    pub fn name_field(&self) -> FieldId {
        self.name
    }

    pub fn email_field(&self) -> FieldId {
        self.email
    }

    /// The identity entered, trimmed.
    pub fn result(&self, _cx: &App) -> GitIdentity {
        GitIdentity::new(self.form.text(self.name).trim(), self.form.text(self.email).trim())
    }

    /// Types into the fields (the view does this through `form::edit`).
    pub fn set(&mut self, name: &str, email: &str, cx: &mut Context<Self>) {
        let (name_id, email_id) = (self.name, self.email);
        form::edit(self, cx, |form| {
            form.set_text(name_id, name);
            form.set_text(email_id, email);
        });
    }
}

impl EventEmitter<DialogEvent> for IdentityFormDialog {}

impl FormModel for IdentityFormDialog {
    fn form(&self) -> &Form {
        &self.form
    }

    fn form_mut(&mut self) -> &mut Form {
        &mut self.form
    }
}

impl DialogModel for IdentityFormDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, cx: &App) -> bool {
        self.form_can_accept(cx)
    }

    fn on_accepting(&mut self, _cancel: &Cancel, cx: &mut Context<Self>) -> Accepting {
        self.state.error = self.editor.check(&self.result(cx), self.editing);
        if self.state.error.is_none() { Accepting::Close } else { Accepting::Stay }
    }
}
