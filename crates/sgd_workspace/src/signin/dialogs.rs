//! The sign-in dialogs' models: what each says and what it answers. The views (`sgd_app::dialogs::signin_views`) only
//! bind. A secret lives in a `Secret` (no readable `Debug`, overwritten when dropped); the view hands it over as the
//! field changes, and the flow takes the answer when the dialog closes.

use gpui::{EventEmitter, SharedString};

use super::request::{
    CertificatePrompt, CredentialsPrompt, CredentialsReason, HostKeyChangedPrompt, LargeFilesServer, PassphrasePrompt,
    RedirectPrompt, SshQuestionPrompt, UnknownHostPrompt, WindowsAccountPrompt,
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

/// "Unknown SSH server": the fingerprint to compare, Trust and continue, Cancel (which has the focus). Where the SSH
/// settings do not let the app add a server to known_hosts (`StrictHostKeyChecking yes`) there is no Trust: the dialog
/// names the file to edit (and the alias the key goes under) and has Close only.
pub struct UnknownHostDialog {
    state: DialogState,
    prompt: UnknownHostPrompt,
}

impl UnknownHostDialog {
    pub fn new(prompt: UnknownHostPrompt) -> Self {
        let mut state = DialogState::new("Unknown SSH server");
        state.subtitle = Some(server(&prompt.host, prompt.port).into());
        if prompt.strict {
            state.primary_text = "Close".into();
            state.cancel_text = None;
        } else {
            state.primary_text = "Trust and continue".into();
            state.initial_focus_cancel = true;
        }
        state.width = 560.0;
        Self { state, prompt }
    }

    /// Nothing can be trusted here: the person edits known_hosts themselves.
    pub fn is_strict(&self) -> bool {
        self.prompt.strict
    }

    /// Where the key is (or would be) written, and under what name when that is not the host's own.
    pub fn alias_note(&self) -> Option<String> {
        let alias = self.prompt.alias.as_deref()?;
        Some(if self.prompt.strict {
            format!("In known_hosts this server is listed as {alias} (HostKeyAlias in your SSH settings).")
        } else {
            format!("The key is saved in known_hosts as {alias} (HostKeyAlias in your SSH settings).")
        })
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

    pub fn advice(&self) -> String {
        if !self.prompt.strict {
            return "Compare it with the fingerprint the server's owner publishes, and trust it only if they are identical."
                .to_string();
        }
        let name = self.prompt.alias.as_deref().unwrap_or(&self.prompt.host);
        format!(
            "Your SSH settings (StrictHostKeyChecking) do not let this app add servers to known_hosts, so there is nothing to trust here. Compare the fingerprint with the one the server's owner publishes, then add the key for {name} to {} yourself (for example with ssh-keyscan), or change the setting, and try again.",
            self.prompt.known_hosts_file.display()
        )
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
        if self.prompt.revoked {
            return "The connection was refused and nothing was sent. A revoked key is one someone marked as no longer to be trusted, for example because it was stolen.";
        }
        "The connection was refused and nothing was sent. Someone may be intercepting it, or the server was reinstalled."
    }

    pub fn how_to_continue(&self) -> String {
        let file = self
            .prompt
            .known_hosts_file
            .as_ref()
            .map(|file| file.display().to_string())
            .unwrap_or_else(|| "known_hosts in your .ssh folder".to_string());
        if self.prompt.revoked {
            return format!(
                "Do not connect to this server with this key. Ask the server's owner for its current key and fingerprint. Do not remove the revoked line from {file}: it is what keeps this key out."
            );
        }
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
        let title = if prompt.signing { "Unlock your signing key" } else { "Key passphrase" };
        let mut state = DialogState::new(title);
        state.primary_text = "Unlock key".into();
        Self { state, prompt, secret: Secret::new() }
    }

    pub fn key_path(&self) -> String {
        self.prompt.key_path.display().to_string()
    }

    pub fn is_for_signing(&self) -> bool {
        self.prompt.signing
    }

    /// Shown after a refusal.
    pub fn problem(&self) -> Option<&'static str> {
        self.prompt.rejected.then_some("That passphrase did not open the key. Try again.")
    }

    pub fn memory_note(&self) -> &'static str {
        if self.prompt.signing {
            return "The passphrase is used for this operation only and is never saved. To be asked less often, load the key into your SSH agent.";
        }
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

/// A question of the person's own ssh program: a password, or anything else (a code, a PIN). The program's words can come
/// from the server, so they stand apart from the app's own and are named as what they are.
pub struct SshQuestionDialog {
    state: DialogState,
    prompt: SshQuestionPrompt,
    secret: Secret,
    is_shown: bool,
}

/// The most lines of the program's words that are shown.
const MOST_QUESTION_LINES: usize = 12;

impl SshQuestionDialog {
    pub fn new(prompt: SshQuestionPrompt) -> Self {
        let mut state = match &prompt.password {
            Some((_, host)) => DialogState::new(format!("Sign in to {host}")),
            None => DialogState::new("Question from SSH"),
        };
        state.primary_text = if prompt.password.is_some() { "Sign in".into() } else { "Send answer".into() };
        // (the server of the person's address; for a password only when ssh asks for another one, a jump server)
        let is_other = prompt.password.as_ref().is_none_or(|(_, host)| !host.eq_ignore_ascii_case(&prompt.host));
        state.subtitle = (is_other && !prompt.host.is_empty()).then(|| {
            let target = server(&prompt.host, prompt.port);
            if prompt.password.is_some() { format!("To connect to {target}").into() } else { target.into() }
        });
        Self { state, prompt, secret: Secret::new(), is_shown: false }
    }

    /// Asked by a signing program: there is no server.
    pub fn is_for_signing(&self) -> bool {
        self.prompt.host.is_empty()
    }

    pub fn headline(&self) -> String {
        match &self.prompt.password {
            Some((user, host)) => format!("Your SSH program asks for the password of {user}@{host}."),
            None => "Your SSH program asks:".to_string(),
        }
    }

    /// The program's own words, for a block of their own.
    pub fn quoted(&self) -> Option<String> {
        if self.prompt.password.is_some() {
            return None;
        }
        let mut lines: Vec<&str> = self.prompt.text.lines().take(MOST_QUESTION_LINES + 1).collect();
        if lines.len() > MOST_QUESTION_LINES {
            lines[MOST_QUESTION_LINES] = "...";
        }
        Some(lines.join("\n"))
    }

    pub fn origin_note(&self) -> Option<&'static str> {
        self.prompt.password.is_none().then_some(if self.is_for_signing() {
            "This text comes from your signing program."
        } else {
            "This text comes from your SSH program or the server."
        })
    }

    pub fn answer_label(&self) -> &'static str {
        if self.prompt.password.is_some() { "Password" } else { "Answer" }
    }

    /// Shown after a refusal.
    pub fn problem(&self) -> Option<&'static str> {
        self.prompt.rejected.then_some(if self.prompt.password.is_some() {
            "That password was not accepted. Try again."
        } else {
            "That answer was not accepted. Try again."
        })
    }

    pub fn memory_note(&self) -> &'static str {
        if self.prompt.password.is_some() {
            "The password is kept in memory until the app closes. It is never saved."
        } else {
            "The answer is used once and is not saved."
        }
    }

    /// An answer that is no password can be looked at while it is typed.
    pub fn can_show(&self) -> bool {
        self.prompt.password.is_none()
    }

    pub fn is_shown(&self) -> bool {
        self.is_shown
    }

    pub fn set_shown(&mut self, shown: bool) {
        self.is_shown = shown && self.can_show();
    }

    pub fn set_secret(&mut self, secret: Secret) {
        self.secret = secret;
    }

    /// The answer, once the dialog was accepted.
    pub fn take_secret(&mut self) -> Secret {
        std::mem::take(&mut self.secret)
    }
}

impl EventEmitter<DialogEvent> for SshQuestionDialog {}

impl DialogModel for SshQuestionDialog {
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
    /// `http` or `https`, and the server as the address names it (the host, with a port that is not the scheme's own).
    scheme: String,
    server: String,
}

/// The scheme and the server of an address (`https://user@host:8443/path`): the host with its port when that is not the
/// scheme's default, never the user information.
fn scheme_and_server(url: &str, host: &str) -> (String, String) {
    let Some((scheme, rest)) = url.split_once("://") else { return (String::new(), host.to_string()) };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit_once('@').map_or(authority, |(_, authority)| authority);
    let default = if scheme.eq_ignore_ascii_case("http") { "80" } else { "443" };
    let port = match authority.rsplit_once(':') {
        Some((_, port)) if !port.contains(']') && !port.is_empty() && port != default => Some(port),
        _ => None,
    };
    // the engine's name of the server has the port where the address has one
    let port = port.filter(|port| !host.ends_with(&format!(":{port}")));
    let server = port.map_or_else(|| host.to_string(), |port| format!("{host}:{port}"));
    (scheme.to_ascii_lowercase(), server)
}

impl CredentialsDialog {
    pub fn new(prompt: CredentialsPrompt, can_save: bool, os: OsFamily) -> Self {
        let (scheme, server) = scheme_and_server(&prompt.url, &prompt.host);
        let mut state = DialogState::new(format!("Sign in to {server}"));
        state.primary_text = "Sign in".into();
        // A server that only the repository names: nothing is filled in or ticked, and Cancel is where the person starts.
        let stranger = prompt.large_files == Some(LargeFilesServer::NamedByRepository);
        state.initial_focus_cancel = stranger;
        let username = prompt.username.clone().filter(|_| !stranger || prompt.username_locked).unwrap_or_default();
        let store_name = match os {
            OsFamily::Windows => "Windows Credential Manager",
            OsFamily::MacOs => "the macOS Keychain",
            OsFamily::Linux => "the desktop's password store",
        };
        let save = can_save && !stranger;
        Self { state, prompt, username, secret: Secret::new(), can_save, save, store_name, scheme, server }
    }

    /// The server as the address names it, with its port when that is not the scheme's own.
    pub fn server(&self) -> &str {
        &self.server
    }

    /// The address is plain `http`: the password or token would cross the network as readable text.
    pub fn is_unencrypted(&self) -> bool {
        self.scheme == "http"
    }

    /// Shown, in the danger colour, when the address is not encrypted.
    pub fn unencrypted_warning(&self) -> Option<String> {
        // (of large files the server can be one that `.lfsconfig` or `lfs.url` names: the remote's address is not it)
        let change = match self.prompt.large_files {
            None => ", or change the remote's address to https",
            Some(_) => "",
        };
        self.is_unencrypted().then(|| {
            format!(
                "This address is not encrypted (http). A password or token sent to {} can be read by anyone on the network. Sign in only if you trust the network{change}.",
                self.server
            )
        })
    }

    /// The address names the user (`https://name@host/...`): no other name can sign in, so the field is read only.
    pub fn username_locked(&self) -> bool {
        self.prompt.username_locked && self.prompt.username.as_deref().is_some_and(|name| !name.is_empty())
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

    /// Why the dialog is here; after a refusal it says so, and says what happens to a saved sign-in.
    pub fn message(&self) -> String {
        let asks = self.message_for_reason();
        let server = &self.server;
        match self.prompt.large_files {
            None => asks,
            Some(LargeFilesServer::Expected) => format!("This is for the repository's large files (Git LFS). {asks}"),
            Some(LargeFilesServer::OverHttpsForSsh) => format!(
                "This is for the repository's large files (Git LFS): {server} is asked for them over HTTPS, where your SSH key does not count. {asks}"
            ),
            Some(LargeFilesServer::NamedByRepository) => format!(
                "The repository's .lfsconfig asks for its large files at {server}, which neither the remote nor your own settings name for them. Sign in only if you trust that server. {asks}"
            ),
        }
    }

    /// Why a header of the person's own was not sent to this server.
    pub fn header_note(&self) -> Option<&str> {
        self.prompt.header_kept_back.as_deref()
    }

    fn message_for_reason(&self) -> String {
        match self.prompt.reason {
            CredentialsReason::NothingStored => format!("{} asks you to sign in.", self.server),
            CredentialsReason::Rejected if self.prompt.saved_refused => format!(
                "{} did not accept the sign-in saved on this computer. Enter the current password or token. The saved one stays as it is until the server accepts the new one.",
                self.server
            ),
            CredentialsReason::Rejected => format!(
                "{} did not accept that sign-in. Check the user name and the password or token, then try again.",
                self.server
            ),
        }
    }

    /// A saved sign-in was refused: the box then replaces it.
    pub fn replaces_saved(&self) -> bool {
        self.prompt.saved_refused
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
        if !self.username_locked() {
            self.username = username.to_string();
        }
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
        if self.prompt.saved_refused {
            format!("Replace the sign-in saved in {}", self.store_name)
        } else {
            format!("Save in {}", self.store_name)
        }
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
        let shown = prompt.origin.strip_prefix("https://").unwrap_or(&prompt.origin).to_string();
        let mut state = DialogState::new(format!("Sign in to {shown} with your Windows account?"));
        state.primary_text = "Sign in".into();
        // NTLM also takes a name and password: a third button for that
        if prompt.password.is_some() {
            state.secondary_text = Some("Use a name and password".into());
        }
        state.initial_focus_cancel = true;
        state.width = 480.0;
        Self { state, prompt }
    }

    pub fn host(&self) -> &str {
        &self.prompt.host
    }

    /// The person chose a name and password instead of the Windows account.
    pub fn wants_password(&self) -> bool {
        self.state.chose_secondary()
    }

    pub fn message(&self) -> SharedString {
        let unencrypted = if self.prompt.origin.starts_with("http://") {
            " This address is not encrypted (http): anyone on the network can see the exchange."
        } else {
            ""
        };
        format!(
            "{} asks for your Windows account. The app sends your account name and a proof of it to this server only: {} (this scheme, host and port). Nothing is sent before you agree. It remembers your choice for that address; remove it under Settings.{unencrypted}",
            self.prompt.host, self.prompt.origin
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

    /// Said when another certificate was trusted for this server before: trusting this one replaces it.
    pub fn replaces_note(&self) -> Option<String> {
        self.prompt.replaces.as_ref().map(|old| {
            format!(
                "You trusted another certificate for this server earlier ({old}). Trusting this one replaces it. An owner who renews the certificate causes this, and so can someone intercepting the connection."
            )
        })
    }
}

fn server_of(prompt: &CertificatePrompt) -> String {
    match prompt.port {
        Some(port) if port != 443 => format!("{}:{port}", prompt.host),
        _ => prompt.host.clone(),
    }
}

dialog_model!(CertificateDialog);

/// "Server moved": the server sent the app to another address. Close only: the old and the new address, and what to
/// change.
pub struct RedirectRefusedDialog {
    state: DialogState,
    prompt: RedirectPrompt,
}

impl RedirectRefusedDialog {
    pub fn new(prompt: RedirectPrompt) -> Self {
        let mut state = DialogState::new("Server moved");
        state.primary_text = "Close".into();
        state.cancel_text = None;
        state.width = 560.0;
        Self { state, prompt }
    }

    pub fn prompt(&self) -> &RedirectPrompt {
        &self.prompt
    }

    pub fn headline(&self) -> String {
        format!("{} sent this app to another address. The app does not follow it.", self.prompt.from)
    }

    pub fn from_label(&self) -> &'static str {
        "The address you use"
    }

    pub fn to_label(&self) -> &'static str {
        "Where the server sent the app"
    }

    pub fn from(&self) -> &str {
        &self.prompt.from
    }

    pub fn to(&self) -> &str {
        &self.prompt.to
    }

    pub fn consequence(&self) -> &'static str {
        "Nothing was sent there: no password, token or header."
    }

    pub fn what_to_change(&self) -> &'static str {
        "If the new address is the right one, change the address of the remote (Repository settings, or the address you typed) and try again. If you did not expect this, do not sign in at the new address."
    }
}

dialog_model!(RedirectRefusedDialog);
