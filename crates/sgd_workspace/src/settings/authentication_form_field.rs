//! Port of `Settings/AuthenticationFormField.cs` and `Settings/SettingsAuthenticationChoice.cs`.
//!
//! The authentication fields as one field of a form dialog such as the clone dialog: it follows a URL, validates with
//! the mode, and is rendered by the app's authentication view. `authentication` is `None` for Git defaults.
//!
//! Deviations: C#'s `AuthenticationFormField` is a `FormField` subclass; Rust's `FieldKind` is a closed enum and its
//! validation takes no `cx`, so this is a companion value instead: the dialog keeps it next to its `Form`, calls
//! `set_url` when its URL field changes, and includes `validation_error` in `FormModel::validate` (which has a `cx`).
//! `SettingsAuthenticationChoice` is the header's `IAuthenticationChoice`: the clone dialog's own form fields (the mode,
//! the SSH client, the private key file), not an `AuthenticationFields` entity, because the header's trait has no
//! `cx` and the clone dialog's generic form view draws it. Not in the form: the detection line under the fields (what
//! was found for the mode), and the auto-filled client path; an empty SSH client is found when the choice is checked
//! (on the worker that checks it), and the clone uses what was found.

use std::sync::{Arc, Mutex};

use gpui::{App, Entity};

use super::remote_authentication::{AuthenticationMode, AuthenticationRules};
use super::{AuthenticationFields, GitAuthentication, GitAuthenticationKind};
use crate::dialogs::{ChoiceField, ChoiceItem, FieldId, Form, FormField, PathField, PathPickMode};
use crate::header::AuthenticationChoice;
use crate::platform::{SshClientKind, ToolDiscovery};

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
    git_path: Option<String>,
    mode: Option<FieldId>,
    client: Option<FieldId>,
    key: Option<FieldId>,
    /// The SSH client a check found for an empty field.
    found_client: Arc<Mutex<Option<String>>>,
}

impl SettingsAuthenticationChoice {
    /// `git_path` is the Git executable in use (it can lead to its own OpenSSH client).
    pub fn new(discovery: Arc<ToolDiscovery>, git_path: Option<String>) -> Self {
        let modes = AuthenticationMode::for_os(discovery.probe().os());
        Self { modes, discovery, git_path, mode: None, client: None, key: None, found_client: Arc::default() }
    }

    fn key_of(mode: &AuthenticationMode) -> String {
        mode.kind.to_number().to_string()
    }

    fn mode_in(&self, form: &Form) -> AuthenticationMode {
        let kind = self.mode.and_then(|id| form.selected(id)).and_then(|item| item.key.parse::<i32>().ok());
        kind.and_then(|number| self.modes.iter().copied().find(|mode| mode.kind.to_number() == number))
            .unwrap_or(AuthenticationMode::GIT_DEFAULTS)
    }

    /// The value as typed, before an empty client is looked for.
    fn typed(&self, form: &Form) -> Option<GitAuthentication> {
        let kind = self.mode_in(form).kind;
        let client = self.client.map(|id| form.text(id).trim().to_string()).unwrap_or_default();
        let key = self.key.map(|id| form.text(id).trim().to_string()).unwrap_or_default();
        match kind {
            GitAuthenticationKind::GitDefaults => None,
            GitAuthenticationKind::HttpsGcm => Some(GitAuthentication { kind, client_path: None, key_path: None }),
            GitAuthenticationKind::OpenSshKey => {
                Some(GitAuthentication { kind, client_path: Some(client), key_path: Some(key) })
            }
            _ => Some(GitAuthentication { kind, client_path: Some(client), key_path: None }),
        }
    }

    fn with_found_client(&self, value: Option<GitAuthentication>) -> Option<GitAuthentication> {
        let mut value = value?;
        if value.client_path.as_deref().is_some_and(str::is_empty)
            && let Some(found) = self.found_client.lock().expect("the found client is not poisoned").clone()
        {
            value.client_path = Some(found);
        }
        Some(value)
    }

    fn show(&self, form: &mut Form) {
        let mode = self.mode_in(form);
        let (client, key) = (
            matches!(
                mode.kind,
                GitAuthenticationKind::OpenSshKey
                    | GitAuthenticationKind::OpenSshAgent
                    | GitAuthenticationKind::Pageant
            ),
            mode.kind == GitAuthenticationKind::OpenSshKey,
        );
        if let Some(id) = self.mode {
            form.field_mut(id).hint = Some(mode.description.into());
        }
        if let Some(id) = self.client {
            let field = form.field_mut(id);
            field.visible = client;
            field.hint = Some(
                if mode.kind == GitAuthenticationKind::Pageant {
                    "Plink. Leave it empty to use the one found."
                } else {
                    "Leave it empty to use the one found."
                }
                .into(),
            );
        }
        if let Some(id) = self.key {
            form.field_mut(id).visible = key;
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
        let mut client = FormField::from(PathField::new("SSH client", PathPickMode::OpenFile));
        client.visible = false;
        let mut key = FormField::from(PathField::new("Private key file", PathPickMode::OpenFile).required());
        key.visible = false;
        vec![mode, client, key]
    }

    fn attach(&mut self, ids: Vec<FieldId>) {
        if let [mode, client, key] = ids[..] {
            self.mode = Some(mode);
            self.client = Some(client);
            self.key = Some(key);
        }
    }

    fn field_changed(&mut self, field: FieldId, form: &mut Form) {
        if Some(field) == self.mode {
            // R32: Plink and OpenSSH clients are not interchangeable.
            if let Some(client) = self.client {
                form.set_text(client, "");
            }
            *self.found_client.lock().expect("the found client is not poisoned") = None;
            self.show(form);
        } else if Some(field) == self.client {
            *self.found_client.lock().expect("the found client is not poisoned") = None;
        }
    }

    fn authentication(&self, form: &Form) -> Option<sgd_core::GitAuthentication> {
        self.with_found_client(self.typed(form)).and_then(|value| value.to_core().ok())
    }

    fn check(&self, url: &str, form: &Form) -> Box<dyn FnOnce() -> Option<String> + Send> {
        let value = self.typed(form);
        let (discovery, git_path, found) = (self.discovery.clone(), self.git_path.clone(), self.found_client.clone());
        let url = url.trim().to_string();
        Box::new(move || {
            let mut value = value;
            if let Some(typed) = value.as_mut()
                && typed.client_path.as_deref().is_some_and(str::is_empty)
            {
                let kind = if typed.kind == GitAuthenticationKind::Pageant {
                    SshClientKind::Plink
                } else {
                    SshClientKind::OpenSsh
                };
                if let Some(client) = discovery.ssh_clients(kind, git_path.as_deref()).into_iter().next() {
                    typed.client_path = Some(client.clone());
                    *found.lock().expect("the found client is not poisoned") = Some(client);
                }
            }
            if url.is_empty() {
                return None;
            }
            AuthenticationRules::problem(value.as_ref(), &url, discovery.probe().as_ref())
        })
    }
}
