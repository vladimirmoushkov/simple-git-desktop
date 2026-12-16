//! The sign-in dialogs' models: what each says and what it answers. The views (`sgd_app::dialogs::signin_views`) only
//! bind. A secret lives in a `Secret` (no readable `Debug`, overwritten when dropped); the view hands it over as the
//! field changes, and the flow takes the answer when the dialog closes.

use gpui::{EventEmitter, SharedString};

use super::request::{
    CertificatePrompt, CredentialsPrompt, CredentialsReason, HostKeyChangedPrompt, PassphrasePrompt, UnknownHostPrompt,
    WindowsAccountPrompt,
};
use crate::dialogs::{DialogEvent, DialogModel, DialogState};
use crate::platform::OsFamily;
use crate::secret::Secret;

/// Where GitHub makes personal access tokens.
pub const GITHUB_TOKEN_PAGE: &str = "https://github.com/settings/tokens";

fn server(host: &str, port: u16) -> String {
    if port == 22 { host.to_string() } else { format!("{host}:{port}") }
}

macro_rules! dialog_model {
    ($ty:ty) => {
        impl EventEmitter<DialogEvent> for $ty {}

        impl DialogModel for $ty {
            fn dialog(&self) -> &DialogState {
                &self.state
            }

            fn dialog_mut(&mut self) -> &mut DialogState {
                &mut self.state
            }
        }
    };
}

/// "Unknown SSH server": the fingerprint to compare, Trust and continue, Cancel (which has the focus).
pub struct UnknownHostDialog {
    state: DialogState,
    prompt: UnknownHostPrompt,
}

impl UnknownHostDialog {
    pub fn new(prompt: UnknownHostPrompt) -> Self {
        let mut state = DialogState::new("Unknown SSH server");
        state.subtitle = Some(server(&prompt.host, prompt.port).into());
        state.primary_text = "Trust and continue".into();
        state.initial_focus_cancel = true;
        state.width = 560.0;
        Self { state, prompt }
    }

    pub fn prompt(&self) -> &UnknownHostPrompt {
        &self.prompt
    }

    pub fn server(&self) -> String {
        server(&self.prompt.host, self.prompt.port)
    }

    /// One true sentence: a server never seen, or one known by a key of another type (then the key it offers now is
    /// not the one that was trusted, and known_hosts' own types are named).
    pub fn headline(&self) -> String {
        if self.prompt.known_key_types.is_empty() {
            return format!(
                "{} has not been seen before. Its {} key has this fingerprint.",
                self.server(),
                self.prompt.key_type
            );
        }
        let known: Vec<String> = self.prompt.known_key_types.iter().map(|kind| format!("an {kind} key")).collect();
        format!(
            "The server offers a key of another type than the one you trusted: your known_hosts file holds {} for {}, and it now offers an {} key with this fingerprint.",
            known.join(" and "),
            self.server(),
            self.prompt.key_type
        )
    }

    pub fn fingerprint(&self) -> &str {
        &self.prompt.fingerprint
    }

    pub fn advice(&self) -> &'static str {
        "Compare it with the fingerprint the server's owner publishes, and trust it only if they are identical."
    }
}

dialog_model!(UnknownHostDialog);

/// "Server key changed" or "revoked": nothing to press but Close. The old and the new fingerprints, and the file.
pub struct HostKeyChangedDialog {
    state: DialogState,
    prompt: HostKeyChangedPrompt,
}

impl HostKeyChangedDialog {
    pub fn new(prompt: HostKeyChangedPrompt) -> Self {
        let mut state = DialogState::new(if prompt.revoked { "Server key revoked" } else { "Server key changed" });
        state.subtitle = Some(server(&prompt.host, prompt.port).into());
        state.primary_text = "Close".into();
        state.cancel_text = None;
        state.destructive = false;
        state.width = 560.0;
        Self { state, prompt }
    }

    pub fn prompt(&self) -> &HostKeyChangedPrompt {
        &self.prompt
    }

    pub fn headline(&self) -> String {
        let server = server(&self.prompt.host, self.prompt.port);
        if self.prompt.revoked {
            format!("The host key of {server} is marked as revoked in your known_hosts file.")
        } else {
            format!("The host key of {server} is not the one your known_hosts file holds.")
        }
    }

    pub fn now_label(&self) -> String {
        format!("Offered now ({})", self.prompt.key_type)
    }

    pub fn now(&self) -> &str {
        &self.prompt.fingerprint
    }

    pub fn saved(&self) -> &[String] {
        &self.prompt.known_fingerprints
    }

    pub fn consequence(&self) -> &'static str {
        "The connection was refused and nothing was sent. Someone may be intercepting it, or the server was reinstalled."
    }

    pub fn how_to_continue(&self) -> String {
        let file = self
            .prompt
            .known_hosts_file
            .as_ref()
            .map(|file| file.display().to_string())
            .unwrap_or_else(|| "known_hosts in your .ssh folder".to_string());
        format!(
            "If you expected this, ask the server's owner to confirm the new fingerprint, remove the old line for this server from {file}, and try again."
        )
    }
}

dialog_model!(HostKeyChangedDialog);

/// The passphrase of a private key.
pub struct PassphraseDialog {
    state: DialogState,
    prompt: PassphrasePrompt,
    secret: Secret,
}

impl PassphraseDialog {
    pub fn new(prompt: PassphrasePrompt) -> Self {
        let mut state = DialogState::new("Key passphrase");
        state.primary_text = "Unlock key".into();
        Self { state, prompt, secret: Secret::new() }
    }

    pub fn key_path(&self) -> String {
        self.prompt.key_path.display().to_string()
    }

    /// Shown after a refusal.
    pub fn problem(&self) -> Option<&'static str> {
        self.prompt.rejected.then_some("That passphrase did not open the key. Try again.")
    }

    pub fn memory_note(&self) -> &'static str {
        "The passphrase is kept in memory until the app closes. It is never saved."
    }

    pub fn set_secret(&mut self, secret: Secret) {
        self.secret = secret;
    }

    /// The answer, once the dialog was accepted.
    pub fn take_secret(&mut self) -> Secret {
        std::mem::take(&mut self.secret)
    }
}

impl EventEmitter<DialogEvent> for PassphraseDialog {}

impl DialogModel for PassphraseDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, _cx: &gpui::App) -> bool {
        !self.state.is_busy() && !self.secret.is_empty()
    }

    fn on_closed(&mut self, accepted: bool, _cx: &mut gpui::Context<Self>) {
        if !accepted {
            self.secret.clear();
        }
    }
}

/// A user name and a password or token for an HTTPS server.
pub struct CredentialsDialog {
    state: DialogState,
    prompt: CredentialsPrompt,
    username: String,
    secret: Secret,
    can_save: bool,
    save: bool,
    store_name: &'static str,
}

impl CredentialsDialog {
    pub fn new(prompt: CredentialsPrompt, can_save: bool, os: OsFamily) -> Self {
        let mut state = DialogState::new(format!("Sign in to {}", prompt.host));
        state.primary_text = "Sign in".into();
        let username = prompt.username.clone().unwrap_or_default();
        let store_name = match os {
            OsFamily::Windows => "Windows Credential Manager",
            OsFamily::MacOs => "the macOS Keychain",
            OsFamily::Linux => "the desktop's password store",
        };
        Self { state, prompt, username, secret: Secret::new(), can_save, save: can_save, store_name }
    }

    pub fn prompt(&self) -> &CredentialsPrompt {
        &self.prompt
    }

    pub fn host(&self) -> &str {
        &self.prompt.host
    }

    pub fn is_github(&self) -> bool {
        self.prompt.host.eq_ignore_ascii_case("github.com")
    }

    /// Why the dialog is here; after a refusal it says so.
    pub fn message(&self) -> String {
        match self.prompt.reason {
            CredentialsReason::NothingStored => format!("{} asks you to sign in.", self.prompt.host),
            CredentialsReason::Rejected => format!(
                "{} did not accept that sign-in. Check the user name and the password or token, then try again.",
                self.prompt.host
            ),
        }
    }

    pub fn is_refusal(&self) -> bool {
        self.prompt.reason == CredentialsReason::Rejected
    }

    pub fn github_note(&self) -> Option<&'static str> {
        self.is_github().then_some(
            "GitHub needs a personal access token here, not your account password. Make one on GitHub's token page.",
        )
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn set_username(&mut self, username: &str) {
        self.username = username.to_string();
    }

    pub fn set_secret(&mut self, secret: Secret) {
        self.secret = secret;
    }

    pub fn can_save(&self) -> bool {
        self.can_save
    }

    pub fn save(&self) -> bool {
        self.save
    }

    pub fn set_save(&mut self, save: bool) {
        self.save = save && self.can_save;
    }

    pub fn save_label(&self) -> String {
        format!("Save in {}", self.store_name)
    }

    /// The answer: the user name, the secret and whether to keep them.
    pub fn take_answer(&mut self) -> (String, Secret, bool) {
        (self.username.trim().to_string(), std::mem::take(&mut self.secret), self.save && self.can_save)
    }
}

impl EventEmitter<DialogEvent> for CredentialsDialog {}

impl DialogModel for CredentialsDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, _cx: &gpui::App) -> bool {
        !self.state.is_busy() && !self.username.trim().is_empty() && !self.secret.is_empty()
    }

    fn on_closed(&mut self, accepted: bool, _cx: &mut gpui::Context<Self>) {
        if !accepted {
            self.secret.clear();
        }
    }
}

/// "Sign in to {host} with your Windows account?"
pub struct WindowsAccountDialog {
    state: DialogState,
    prompt: WindowsAccountPrompt,
}

impl WindowsAccountDialog {
    pub fn new(prompt: WindowsAccountPrompt) -> Self {
        let mut state = DialogState::new(format!("Sign in to {} with your Windows account?", prompt.host));
        state.primary_text = "Sign in".into();
        state.initial_focus_cancel = true;
        state.width = 480.0;
        Self { state, prompt }
    }

    pub fn host(&self) -> &str {
        &self.prompt.host
    }

    pub fn message(&self) -> SharedString {
        format!(
            "{} asks for your Windows account. The app sends your account name and a proof of it to this server only. It remembers your choice for this server; remove it under Settings.",
            self.prompt.host
        )
        .into()
    }
}

dialog_model!(WindowsAccountDialog);

/// "Untrusted certificate": the fingerprint and Trust for this server (Cancel has the focus).
pub struct CertificateDialog {
    state: DialogState,
    prompt: CertificatePrompt,
}

impl CertificateDialog {
    pub fn new(prompt: CertificatePrompt) -> Self {
        let mut state = DialogState::new("Untrusted certificate");
        state.subtitle = Some(server_of(&prompt).into());
        state.primary_text = "Trust for this server".into();
        state.initial_focus_cancel = true;
        state.width = 520.0;
        Self { state, prompt }
    }

    pub fn prompt(&self) -> &CertificatePrompt {
        &self.prompt
    }

    pub fn server(&self) -> String {
        server_of(&self.prompt)
    }

    pub fn headline(&self) -> String {
        format!("This computer does not trust the certificate of {}.", self.server())
    }

    pub fn fingerprint(&self) -> &str {
        &self.prompt.fingerprint
    }

    pub fn advice(&self) -> &'static str {
        "Trust it only if you know this server, for example your company's, and the fingerprint is the one its owner gave you. The app remembers it for this server only."
    }
}

fn server_of(prompt: &CertificatePrompt) -> String {
    match prompt.port {
        Some(port) if port != 443 => format!("{}:{port}", prompt.host),
        _ => prompt.host.clone(),
    }
}

dialog_model!(CertificateDialog);
