//! Port of `Settings/AuthenticationFormField.cs` and `Settings/SettingsAuthenticationChoice.cs`.
//!
//! The authentication fields as one field of a form dialog such as the clone dialog: it follows a URL, validates with
//! the mode, and is rendered by the app's authentication view. `authentication` is `None` for Git defaults.
//!
//! Deviations: C#'s `AuthenticationFormField` is a `FormField` subclass; Rust's `FieldKind` is a closed enum and its
//! validation takes no `cx`, so this is a companion value instead: the dialog keeps it next to its `Form`, calls
//! `set_url` when its URL field changes, and includes `validation_error` in `FormModel::validate` (which has a `cx`).
//! `SettingsAuthenticationChoice` is the header's `IAuthenticationChoice`: the clone dialog's own form fields (the mode,
//! the private key file), not an `AuthenticationFields` entity, because the header's trait has no
//! `cx` and the clone dialog's generic form view draws it. Not in the form: the detection line under the fields (what
//! was found for the mode).

use std::sync::Arc;

use gpui::{App, Entity};

use super::remote_authentication::{AuthenticationMode, AuthenticationRules};
use super::{AuthenticationFields, GitAuthentication, GitAuthenticationKind};
use crate::dialogs::{ChoiceField, ChoiceItem, FieldId, Form, FormField, PathField, PathPickMode};
use crate::header::AuthenticationChoice;
use crate::platform::ToolDiscovery;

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

/// The clone dialog's authentication slot filled with the settings area's rules. After the clone the header saves
/// the choice for origin with `RemoteAuthenticationStore::set`. C#: `SettingsAuthenticationChoice`.
pub struct SettingsAuthenticationChoice {
    modes: Vec<AuthenticationMode>,
    discovery: Arc<ToolDiscovery>,
    mode: Option<FieldId>,
    key: Option<FieldId>,
}

impl SettingsAuthenticationChoice {
    pub fn new(discovery: Arc<ToolDiscovery>) -> Self {
        let modes = AuthenticationMode::for_os(discovery.probe().os());
        Self { modes, discovery, mode: None, key: None }
    }

    fn key_of(mode: &AuthenticationMode) -> String {
        mode.kind.to_number().to_string()
    }

    fn mode_in(&self, form: &Form) -> AuthenticationMode {
        let kind = self.mode.and_then(|id| form.selected(id)).and_then(|item| item.key.parse::<i32>().ok());
        kind.and_then(|number| self.modes.iter().copied().find(|mode| mode.kind.to_number() == number))
            .unwrap_or(AuthenticationMode::GIT_DEFAULTS)
    }

    fn typed(&self, form: &Form) -> Option<GitAuthentication> {
        let kind = self.mode_in(form).kind;
        let key = self.key.map(|id| form.text(id).trim().to_string()).unwrap_or_default();
        match kind {
            GitAuthenticationKind::GitDefaults => None,
            GitAuthenticationKind::OpenSshKey => {
                Some(GitAuthentication { kind, client_path: None, key_path: Some(key) })
            }
            _ => Some(GitAuthentication { kind, client_path: None, key_path: None }),
        }
    }

    fn show(&self, form: &mut Form) {
        let mode = self.mode_in(form);
        if let Some(id) = self.mode {
            // the Clone dialog has no field for the account: the address takes it
            let hint = if mode.kind == GitAuthenticationKind::HttpsGcm {
                "Put the account name in the address, such as https://name@example.com/team/project.git."
            } else {
                mode.description
            };
            form.field_mut(id).hint = Some(hint.into());
        }
        if let Some(id) = self.key {
            form.field_mut(id).visible = mode.kind == GitAuthenticationKind::OpenSshKey;
        }
    }
}

impl AuthenticationChoice for SettingsAuthenticationChoice {
    fn fields(&self) -> Vec<FormField> {
        let items: Vec<ChoiceItem> =
            self.modes.iter().map(|mode| ChoiceItem::new(Self::key_of(mode), mode.name)).collect();
        let mut mode = FormField::from(
            ChoiceField::new("Authentication", items).selected_key(Self::key_of(&AuthenticationMode::GIT_DEFAULTS)),
        );
        mode.hint = Some(AuthenticationMode::GIT_DEFAULTS.description.into());
        let mut key = FormField::from(PathField::new("Private key file", PathPickMode::OpenFile).required());
        key.visible = false;
        vec![mode, key]
    }

    fn attach(&mut self, ids: Vec<FieldId>) {
        if let [mode, key] = ids[..] {
            self.mode = Some(mode);
            self.key = Some(key);
        }
    }

    fn field_changed(&mut self, field: FieldId, form: &mut Form) {
        if Some(field) == self.mode {
            self.show(form);
        }
    }

    fn authentication(&self, form: &Form) -> Option<sgd_core::GitAuthentication> {
        self.typed(form).and_then(|value| value.to_core().ok())
    }

    fn check(&self, url: &str, form: &Form) -> Box<dyn FnOnce() -> Option<String> + Send> {
        let value = self.typed(form);
        let discovery = self.discovery.clone();
        let url = url.trim().to_string();
        Box::new(move || {
            if url.is_empty() {
                return None;
            }
            AuthenticationRules::problem(value.as_ref(), &url, discovery.probe().as_ref())
        })
    }
}
