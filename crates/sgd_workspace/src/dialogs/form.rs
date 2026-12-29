//! Form dialogs: fields with per-field validation, rendered by the app's generic form view (label above, hint or
//! error below). Port of `Dialogs/FormDialog.cs`.
//!
//! A form dialog embeds a `Form` next to its `DialogState`, adds its fields in its constructor and keeps their
//! `FieldId`s, and implements `FormModel`; its `DialogModel::can_accept` returns `self.form_can_accept(cx)`. The view
//! changes a field only through `edit`, which also clears the dialog's error (C#: `OnFieldChanged`).
//!
//! C#'s `Revalidate` has no counterpart: validation is computed when the view renders, so data that arrives behind
//! the open dialog is picked up by `cx.notify()`. An untouched field still shows no error.

use super::DialogModel;
use crate::platform::FileFilter;
use crate::settings::AuthenticationFields;
use gpui::{App, Context, Entity, SharedString};
use std::path::Path;
use std::rc::Rc;

/// Checks a field's text; `Some(message)` when it is not acceptable.
pub type Validator = Rc<dyn Fn(&str) -> Option<String>>;

/// A field's position in its form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FieldId(usize);

/// The fields of a form dialog, in display order.
#[derive(Default)]
pub struct Form {
    fields: Vec<FormField>,
    /// Fields the view changed since `edit` last told the dialog (see `FormModel::field_changed`).
    changed: Vec<FieldId>,
}

impl Form {
    pub fn new() -> Self {
        Self::default()
    }

    /// The fields changed since the last call (in order); `edit` hands them to `FormModel::field_changed`.
    fn take_changed(&mut self) -> Vec<FieldId> {
        std::mem::take(&mut self.changed)
    }

    /// Adds a field (C#: `Add`).
    pub fn add(&mut self, field: impl Into<FormField>) -> FieldId {
        self.fields.push(field.into());
        FieldId(self.fields.len() - 1)
    }

    pub fn fields(&self) -> impl Iterator<Item = (FieldId, &FormField)> {
        self.fields.iter().enumerate().map(|(index, field)| (FieldId(index), field))
    }

    pub fn field(&self, id: FieldId) -> &FormField {
        &self.fields[id.0]
    }

    pub fn field_mut(&mut self, id: FieldId) -> &mut FormField {
        &mut self.fields[id.0]
    }

    /// Every visible, enabled field is valid.
    pub fn all_valid(&self) -> bool {
        self.fields.iter().all(FormField::is_valid)
    }

    /// The text of a text or path field ("" for other kinds).
    pub fn text(&self, id: FieldId) -> &str {
        match &self.field(id).kind {
            FieldKind::Text(field) => &field.text,
            FieldKind::Path(field) => &field.text,
            _ => "",
        }
    }

    /// Sets the text of a text or path field; the field counts as edited. Returns whether it changed.
    pub fn set_text(&mut self, id: FieldId, text: impl Into<String>) -> bool {
        let text = text.into();
        let field = self.field_mut(id);
        let target = match &mut field.kind {
            FieldKind::Text(f) => &mut f.text,
            FieldKind::Path(f) => &mut f.text,
            _ => return false,
        };
        if *target == text {
            return false;
        }
        *target = text;
        field.touched = true;
        self.changed.push(id);
        true
    }

    /// The chosen item of a choice field.
    pub fn selected(&self, id: FieldId) -> Option<&ChoiceItem> {
        match &self.field(id).kind {
            FieldKind::Choice(field) => field.selected(),
            _ => None,
        }
    }

    /// Chooses the item with `key` (or none); the field counts as edited. Returns whether it changed.
    pub fn select(&mut self, id: FieldId, key: Option<&str>) -> bool {
        let field = self.field_mut(id);
        let FieldKind::Choice(choice) = &mut field.kind else { return false };
        let key: Option<SharedString> =
            key.filter(|k| choice.items.iter().any(|item| item.key.as_ref() == *k)).map(|k| k.to_string().into());
        if choice.selected == key {
            return false;
        }
        choice.selected = key;
        field.touched = true;
        self.changed.push(id);
        true
    }

    /// Replaces a choice field's items in place (they arrived behind the open dialog), so an open list keeps its
    /// selection: the chosen item stays while it is still listed, otherwise the first item is chosen.
    pub fn set_items(&mut self, id: FieldId, items: Vec<ChoiceItem>) {
        let field = self.field_mut(id);
        let FieldKind::Choice(choice) = &mut field.kind else { return };
        choice.items = items;
        let still_listed = choice.selected.as_ref().is_some_and(|key| choice.items.iter().any(|item| &item.key == key));
        if !still_listed {
            let first = choice.items.first().map(|item| item.key.clone());
            if first != choice.selected {
                choice.selected = first;
                field.touched = true;
            }
        }
    }

    /// Replaces the text of a note (it was read behind the open dialog).
    pub fn set_note(&mut self, id: FieldId, text: impl Into<SharedString>) {
        if let FieldKind::Note(note) = &mut self.field_mut(id).kind {
            *note = text.into();
        }
    }

    pub fn is_checked(&self, id: FieldId) -> bool {
        matches!(&self.field(id).kind, FieldKind::Check(field) if field.checked)
    }

    /// Sets a check field; the field counts as edited. Returns whether it changed.
    pub fn set_checked(&mut self, id: FieldId, checked: bool) -> bool {
        let field = self.field_mut(id);
        let FieldKind::Check(check) = &mut field.kind else { return false };
        if check.checked == checked {
            return false;
        }
        check.checked = checked;
        field.touched = true;
        self.changed.push(id);
        true
    }
}

/// A form dialog. C#: a subclass of `FormDialog`.
pub trait FormModel: DialogModel {
    fn form(&self) -> &Form;
    fn form_mut(&mut self) -> &mut Form;

    /// Cross-field validation: a message to show in the footer that disables the primary button.
    fn validate(&self, _cx: &App) -> Option<String> {
        None
    }

    /// A field was changed by the view (C#: a field's `PropertyChanged` handlers, which a dialog uses to follow one
    /// field with another: a suggested folder, a hint). Changes the dialog makes itself here do not call it again.
    fn field_changed(&mut self, _field: FieldId, _cx: &mut Context<Self>) {}

    /// C#: `FormDialog.CanAccept`: not busy, every field valid, and the cross-field check passes. Call it from
    /// `DialogModel::can_accept`.
    fn form_can_accept(&self, cx: &App) -> bool {
        !self.dialog().is_busy() && self.form().all_valid() && self.validate(cx).is_none()
    }
}

/// Changes the form from the view: the dialog's error goes and the view redraws (C#: `OnFieldChanged`).
pub fn edit<D: FormModel, R>(dialog: &mut D, cx: &mut Context<D>, change: impl FnOnce(&mut Form) -> R) -> R {
    dialog.form_mut().take_changed();
    let result = change(dialog.form_mut());
    for field in dialog.form_mut().take_changed() {
        dialog.field_changed(field, cx);
    }
    // What the dialog changed in its own hooks is not the view's change.
    dialog.form_mut().take_changed();
    dialog.dialog_mut().error = None;
    cx.notify();
    result
}

/// A field in a form. C#: `FormField` and its subclasses.
pub struct FormField {
    label: SharedString,
    /// Muted line under the field ("The folder is created. It must not exist yet.").
    pub hint: Option<SharedString>,
    pub enabled: bool,
    pub visible: bool,
    touched: bool,
    kind: FieldKind,
}

pub enum FieldKind {
    Text(TextField),
    Path(PathField),
    Choice(ChoiceField),
    Check(CheckField),
    /// A paragraph of text inside the form (no input).
    Note(SharedString),
    /// The authentication of a remote: the same fields, drawn by the same view, as in the repository settings. Whether they
    /// are valid is the dialog's to say (`FormModel::validate`): this needs the app's context. C#:
    /// `AuthenticationFormField`.
    Authentication(Entity<AuthenticationFields>),
}

impl FormField {
    fn new(label: SharedString, kind: FieldKind) -> Self {
        Self { label, hint: None, enabled: true, visible: true, touched: false, kind }
    }

    /// A paragraph of text (C#: `NoteField`).
    pub fn note(text: impl Into<SharedString>) -> Self {
        Self::new(SharedString::default(), FieldKind::Note(text.into()))
    }

    pub fn authentication(fields: Entity<AuthenticationFields>) -> Self {
        Self::new("Authentication".into(), FieldKind::Authentication(fields))
    }

    pub fn with_hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn label(&self) -> &SharedString {
        &self.label
    }

    pub fn kind(&self) -> &FieldKind {
        &self.kind
    }

    /// The validation message, or `None` when valid.
    pub fn validation_error(&self) -> Option<String> {
        let lower = self.label.to_lowercase();
        match &self.kind {
            FieldKind::Text(field) => {
                if field.required && field.text.trim().is_empty() {
                    Some(format!("Enter {lower}."))
                } else {
                    field.validate.as_ref().and_then(|validate| validate(&field.text))
                }
            }
            FieldKind::Path(field) => {
                if field.required && field.text.trim().is_empty() {
                    Some(format!("Choose {lower}."))
                } else {
                    field.validate.as_ref().and_then(|validate| validate(&field.text))
                }
            }
            FieldKind::Choice(field) => {
                (field.required && field.selected.is_none()).then(|| format!("Choose {lower}."))
            }
            FieldKind::Check(_) | FieldKind::Note(_) | FieldKind::Authentication(_) => None,
        }
    }

    pub fn is_valid(&self) -> bool {
        !self.visible || !self.enabled || self.validation_error().is_none()
    }

    /// The error is shown only once the user has edited the field (no red text on open).
    pub fn shown_error(&self) -> Option<String> {
        if self.touched { self.validation_error() } else { None }
    }

    pub fn has_shown_error(&self) -> bool {
        self.shown_error().is_some()
    }

    /// What the line under the field says: the shown error, else the hint.
    pub fn hint_or_error(&self) -> Option<SharedString> {
        self.shown_error().map(SharedString::from).or_else(|| self.hint.clone())
    }
}

/// A text box. C#: `TextField`.
pub struct TextField {
    label: SharedString,
    text: String,
    pub placeholder: Option<SharedString>,
    pub required: bool,
    pub multiline: bool,
    pub monospace: bool,
    validate: Option<Validator>,
}

impl TextField {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            text: String::new(),
            placeholder: None,
            required: false,
            multiline: false,
            monospace: false,
            validate: None,
        }
    }

    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.text = text.into();
        self
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    pub fn multiline(mut self) -> Self {
        self.multiline = true;
        self
    }

    pub fn monospace(mut self) -> Self {
        self.monospace = true;
        self
    }

    pub fn validate(mut self, validate: impl Fn(&str) -> Option<String> + 'static) -> Self {
        self.validate = Some(Rc::new(validate));
        self
    }

    pub fn value(&self) -> &str {
        &self.text
    }
}

impl From<TextField> for FormField {
    fn from(field: TextField) -> Self {
        FormField::new(field.label.clone(), FieldKind::Text(field))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathPickMode {
    Folder,
    OpenFile,
    SaveFile,
}

/// A path text box with a browse button that opens the native picker. C#: `PathField`. The app's form view opens
/// the picker (starting at `browse_start`) and sets the chosen path with `Form::set_text`.
pub struct PathField {
    label: SharedString,
    text: String,
    pub mode: PathPickMode,
    pub required: bool,
    validate: Option<Validator>,
    /// The picker's file types (C#: `Filters`). GPUI's pickers cannot show them yet; they are kept for when they can.
    pub filters: Vec<FileFilter>,
}

impl PathField {
    pub fn new(label: impl Into<SharedString>, mode: PathPickMode) -> Self {
        Self { label: label.into(), text: String::new(), mode, required: false, validate: None, filters: Vec::new() }
    }

    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.text = text.into();
        self
    }

    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    pub fn validate(mut self, validate: impl Fn(&str) -> Option<String> + 'static) -> Self {
        self.validate = Some(Rc::new(validate));
        self
    }

    pub fn filters(mut self, filters: Vec<FileFilter>) -> Self {
        self.filters = filters;
        self
    }

    pub fn value(&self) -> &str {
        &self.text
    }

    pub fn browse_tooltip(&self) -> &'static str {
        if self.mode == PathPickMode::Folder { "Choose a folder" } else { "Choose a file" }
    }

    /// Where the picker starts: the folder itself, or the folder of the file typed so far.
    pub fn browse_start(&self) -> Option<String> {
        let text = self.text.trim();
        if text.is_empty() {
            return None;
        }
        let path = Path::new(text);
        if path.is_dir() {
            Some(text.to_string())
        } else {
            path.parent().map(|parent| parent.to_string_lossy().into_owned()).filter(|p| !p.is_empty())
        }
    }

    /// The suggested file name of a save picker.
    pub fn file_name(&self) -> Option<String> {
        Path::new(self.text.trim()).file_name().map(|name| name.to_string_lossy().into_owned())
    }
}

impl From<PathField> for FormField {
    fn from(field: PathField) -> Self {
        FormField::new(field.label.clone(), FieldKind::Path(field))
    }
}

/// One choice: `key` identifies it (selection survives a refreshed list), `label` is what the list shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceItem {
    pub key: SharedString,
    pub label: SharedString,
}

impl ChoiceItem {
    pub fn new(key: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self { key: key.into(), label: label.into() }
    }

    /// An item whose key is its text (a branch, a remote).
    pub fn text(text: impl Into<SharedString>) -> Self {
        let text = text.into();
        Self { key: text.clone(), label: text }
    }
}

/// A choice from a list. C#: `ChoiceField`.
pub struct ChoiceField {
    label: SharedString,
    items: Vec<ChoiceItem>,
    selected: Option<SharedString>,
    pub required: bool,
}

impl ChoiceField {
    /// The first item is chosen unless `selected` names another (C#: `selected ?? items[0]`); required by default.
    pub fn new(label: impl Into<SharedString>, items: Vec<ChoiceItem>) -> Self {
        let selected = items.first().map(|item| item.key.clone());
        Self { label: label.into(), items, selected, required: true }
    }

    pub fn selected_key(mut self, key: impl Into<SharedString>) -> Self {
        let key = key.into();
        if self.items.iter().any(|item| item.key == key) {
            self.selected = Some(key);
        }
        self
    }

    pub fn optional(mut self) -> Self {
        self.required = false;
        self
    }

    pub fn items(&self) -> &[ChoiceItem] {
        &self.items
    }

    pub fn selected(&self) -> Option<&ChoiceItem> {
        self.selected.as_ref().and_then(|key| self.items.iter().find(|item| &item.key == key))
    }
}

impl From<ChoiceField> for FormField {
    fn from(field: ChoiceField) -> Self {
        FormField::new(field.label.clone(), FieldKind::Choice(field))
    }
}

/// A check box. C#: `CheckField`.
pub struct CheckField {
    label: SharedString,
    checked: bool,
}

impl CheckField {
    pub fn new(label: impl Into<SharedString>, checked: bool) -> Self {
        Self { label: label.into(), checked }
    }

    pub fn checked(&self) -> bool {
        self.checked
    }
}

impl From<CheckField> for FormField {
    fn from(field: CheckField) -> Self {
        FormField::new(field.label.clone(), FieldKind::Check(field))
    }
}
