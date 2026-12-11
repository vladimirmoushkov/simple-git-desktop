//! Port of `Settings/AuthenticationFormField.cs` and `Settings/SettingsAuthenticationChoice.cs`.
//!
//! The authentication fields as one field of a form dialog such as the clone dialog: it follows a URL, validates with
//! the mode, and is rendered by the app's authentication view. `authentication` is `None` for Git defaults.
//!
//! Deviations: C#'s `AuthenticationFormField` is a `FormField` subclass; Rust's `FieldKind` is a closed enum and its
//! validation takes no `cx`, so this is a companion value instead: the dialog keeps it next to its `Form`, calls
//! `set_url` when its URL field changes, and includes `validation_error` in `FormModel::validate` (which has a `cx`).
//! `SettingsAuthenticationChoice` does not implement the header's `IAuthenticationChoice` (not ported yet); it has the
//! same members for the clone dialog to use.

use gpui::{App, Context, Entity, Task};
use sgd_core::Cancel;

use super::{AuthenticationFields, GitAuthentication};

/// C#: `AuthenticationFormField`.
#[derive(Clone)]
pub struct AuthenticationFormField {
    fields: Entity<AuthenticationFields>,
}

impl AuthenticationFormField {
    /// `url` is the URL field's text now.
    pub fn new(fields: Entity<AuthenticationFields>, url: &str, cx: &mut App) -> Self {
        fields.update(cx, |fields, cx| fields.set_url(url, cx));
        Self { fields }
    }

    pub fn fields(&self) -> &Entity<AuthenticationFields> {
        &self.fields
    }

    /// The URL field changed.
    pub fn set_url(&self, url: &str, cx: &mut App) {
        self.fields.update(cx, |fields, cx| fields.set_url(url, cx));
    }

    pub fn authentication(&self, cx: &App) -> Option<GitAuthentication> {
        self.fields.read(cx).value()
    }

    pub fn validation_error(&self, cx: &App) -> Option<String> {
        self.fields.read(cx).validation_error()
    }
}

/// The clone dialog's authentication slot filled with the settings area's `AuthenticationFormField`. After the clone
/// the header saves the choice for origin with `RemoteAuthenticationStore::save`. C#: `SettingsAuthenticationChoice`.
#[derive(Clone)]
pub struct SettingsAuthenticationChoice {
    pub field: AuthenticationFormField,
}

impl SettingsAuthenticationChoice {
    pub fn new(field: AuthenticationFormField) -> Self {
        Self { field }
    }

    pub fn authentication(&self, cx: &App) -> Option<GitAuthentication> {
        self.field.authentication(cx)
    }

    /// The settings area's rules for this OS (`AuthenticationRules::problem`), paths checked again on a worker.
    pub fn check(&self, url: &str, cancel: &Cancel, cx: &mut App) -> Task<anyhow::Result<Option<String>>> {
        let url = url.to_string();
        let cancel = cancel.clone();
        self.field.fields.update(
            cx,
            move |fields: &mut AuthenticationFields, cx: &mut Context<AuthenticationFields>| {
                fields.set_url(url, cx);
                fields.check(&cancel, cx)
            },
        )
    }
}
