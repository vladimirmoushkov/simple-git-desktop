//! The typed errors of the built-in network engine. Each says what the person has to do next, so the workspace can
//! show a prompt later without parsing text: [`needs_sign_in`], [`needs_passphrase`], [`unknown_host_key`],
//! [`host_key_changed`], [`untrusted_certificate`] and [`network_refused`] find them in an `anyhow::Error`.

use std::path::PathBuf;

/// Why a sign-in is needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInReason {
    /// Nothing is saved for the address (and no session sign-in was given).
    NothingStored,
    /// A saved or given sign-in was sent and the server refused it.
    Rejected,
    /// A clone: the server answered 404 to a request that carried a sign-in.
    NotShown,
    /// A clone: the server answered 403 to a request that carried a sign-in.
    NotAllowed,
    /// The server asks for the Windows account (NTLM or Negotiate) and the person has not approved that for this
    /// server.
    WindowsAccountNotApproved,
}

/// A sign-in that is asked for large files (Git LFS), which can be on another server than the commits. The dialog has to say
/// so: the person may have signed in for the same remote just before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LargeFiles {
    /// The server that the remote's address or the person's own settings lead to.
    Expected,
    /// The remote is reached by SSH. For the large files its server is asked over HTTPS, where the SSH key counts for nothing.
    OfAnSshRemote,
    /// The repository's `.lfsconfig` leads to this server. The remote, if there is one, is on another, and the person's own
    /// settings name none or another for the large files of this remote. That file is a stranger's: the
    /// person has to be told that it is the repository that asks, and for which server, before a password is typed.
    AskedByTheRepository,
}

/// Where a sign-in for this question would be kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SignInPlace {
    /// Saved for the server.
    #[default]
    Server,
    /// A clone: for the server, or for the repository alone. `fixed`: only the latter tells the repository from the others
    /// on the server later.
    /// `offered`: there is a store to save in, so the dialog can offer to keep the sign-in to the repository.
    Choice { repository: String, fixed: bool, offered: bool },
    /// The repository is kept apart.
    Repository { repository: String },
    /// Nowhere: the Git settings switch saved sign-ins off for this address (an empty `credential.helper`). It stays in memory
    /// for this repository alone, until the app closes, whatever the person answers about saving. `clone`: in a clone.
    NotSaved { repository: String, clone: bool },
}

impl SignInPlace {
    /// The repository that the sign-in can be, or is, kept for alone.
    pub(crate) fn repository(&self) -> Option<&str> {
        match self {
            SignInPlace::Server => None,
            SignInPlace::Choice { repository, .. }
            | SignInPlace::Repository { repository }
            | SignInPlace::NotSaved { repository, .. } => Some(repository),
        }
    }
}

/// The server wants a user name and a password or token, and the app has none it may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsSignIn {
    /// The remote's address as the transport saw it (no credentials). For large files that the repository asks for, only
    /// `scheme://host[:port]`, which is what a sign-in belongs to.
    pub url: String,
    /// The server's name as the connection uses it, with the port where the address has one.
    pub host: String,
    /// The user name the address or the saved sign-in carries, if any.
    pub username: Option<String>,
    pub reason: SignInReason,
    /// The refused sign-in is one saved in the system's store (so the person can replace it or forget it); false for
    /// one typed in this session. With `NotShown` and `NotAllowed`: the one that was sent is a saved one.
    pub saved_refused: bool,
    /// The address itself names the user: only that account can sign in, so the user name is not for the person to
    /// change (a sign-in of another name would never be offered).
    pub username_locked: bool,
    /// The server also takes a user name and password (NTLM does, besides the Windows account): a question about the
    /// Windows account can offer that too.
    pub password_allowed: bool,
    /// Set when it is for large files, and not for the commits.
    pub large_files: Option<LargeFiles>,
    /// A header that the person set was not sent to this server: a sentence that says so and names the setting to use, never
    /// the header.
    pub header_kept_back: Option<String>,
    pub place: SignInPlace,
    /// The accounts saved for the server, for a question of a clone whose address names nobody (with `NotShown` and
    /// `NotAllowed` without the one that was just sent). Names only.
    pub other_accounts: Vec<String>,
    /// A sentence about a credential helper of the Git settings that is not run.
    pub helper_not_used: Option<String>,
    /// For `NotShown` and `NotAllowed`: what the operation says when the person gives no other sign-in.
    pub failure: Option<String>,
}

impl std::fmt::Display for NeedsSignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.large_files {
            None => {}
            Some(LargeFiles::Expected) => write!(f, "This is for the large files (Git LFS) of the repository. ")?,
            Some(LargeFiles::OfAnSshRemote) => write!(
                f,
                "This is for the large files (Git LFS) of the repository: {} is asked for them over HTTPS, where your SSH \
                 key does not count. ",
                self.host
            )?,
            Some(LargeFiles::AskedByTheRepository) => write!(
                f,
                "The repository's .lfsconfig asks for its large files at {}, which neither the remote nor your own \
                 settings name for them. Sign in only if you trust that server. ",
                self.host
            )?,
        }
        match self.reason {
            SignInReason::NothingStored => {
                write!(f, "Sign in to {} to continue. No saved sign-in was found for {}.", self.host, self.url)
            }
            SignInReason::Rejected => match &self.username {
                Some(user) => write!(f, "{} did not accept the sign-in for {user}. Sign in again.", self.host),
                None => write!(f, "{} did not accept the saved sign-in. Sign in again.", self.host),
            },
            SignInReason::NotShown => write!(
                f,
                "{} says that there is no repository at this address, or that {} may not see it.",
                self.host,
                self.username.as_deref().filter(|name| !name.is_empty()).unwrap_or("this account")
            ),
            SignInReason::NotAllowed => write!(
                f,
                "{} does not let {} read this repository.",
                self.host,
                self.username.as_deref().filter(|name| !name.is_empty()).unwrap_or("this account")
            ),
            SignInReason::WindowsAccountNotApproved => write!(
                f,
                "{} asks for your Windows account. Approve signing in to this server with your Windows account to \
                 continue.",
                self.host
            ),
        }?;
        self.header_kept_back.as_ref().map_or(Ok(()), |note| write!(f, " {note}"))
    }
}

impl std::error::Error for NeedsSignIn {}

/// The HTTP status of an answer that libgit2 refused, from its words (its own client's, and those over WinHTTP).
pub(crate) fn http_status(error: &git2::Error) -> Option<u16> {
    if error.class() != git2::ErrorClass::Http {
        return None;
    }
    ["unexpected http status code: ", "request failed with status code: "]
        .iter()
        .find_map(|words| error.message().strip_prefix(words))?
        .parse()
        .ok()
}

/// What to say after "fatal: unable to access '…': " for a 403 or a 404. `sent` is the account whose sign-in went with
/// the request; `own_header` says that the person's own `Authorization` header did.
pub(crate) fn status_words(status: u16, host: &str, sent: Option<&str>, own_header: bool) -> Option<String> {
    let user = sent.map(|user| if user.is_empty() { "this account" } else { user });
    let mut words = match (status, user) {
        (404, None) => format!(
            "{host} says there is no repository at this address (HTTP 404). Some servers answer this too when a repository \
             is private. Check the address."
        ),
        (404, Some(user)) => {
            format!("{host} says there is no repository at this address, or that {user} may not see it (HTTP 404).")
        }
        (403, None) => format!("{host} refuses access without asking for a sign-in (HTTP 403)."),
        (403, Some(user)) => format!("{host} does not let {user} use this repository (HTTP 403)."),
        _ => return None,
    };
    if own_header {
        words.push_str(" The Authorization header of http.extraHeader was sent.");
    }
    Some(words)
}

/// What a passphrase is asked for. One given for the one is never used for the other.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SshPurpose {
    /// To connect to a server. The passphrase is kept in memory until the app closes.
    #[default]
    Connect,
    /// To sign a commit or a tag. The passphrase is kept until the operation ends ([`crate::SigningPassphrases`]).
    Sign,
}

/// The private key is protected by a passphrase the app does not have (or the one it has is wrong).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsPassphrase {
    pub key_path: PathBuf,
    /// True when a passphrase was given and the key still did not open.
    pub rejected: bool,
    pub purpose: SshPurpose,
}

impl std::fmt::Display for NeedsPassphrase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.rejected {
            write!(f, "The passphrase for the key {} is wrong. Enter it again.", self.key_path.display())
        } else {
            write!(f, "The key {} is protected by a passphrase. Enter it to continue.", self.key_path.display())
        }
    }
}

impl std::error::Error for NeedsPassphrase {}

/// The server's SSH host key is not in known_hosts. Nothing was sent. After the person has compared the fingerprint,
/// [`crate::Git::trust_host_key`] records it and the operation can be tried again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownHostKey {
    pub host: String,
    pub port: u16,
    /// "ssh-ed25519", "ecdsa-sha2-nistp256", "ssh-rsa" ...
    pub key_type: String,
    /// "SHA256:" and the unpadded base64 of the key's SHA-256, as OpenSSH shows it.
    pub fingerprint: String,
    /// The key as it is written in a known_hosts line (the wire format). Empty: the person's own ssh program asks, and
    /// writes the key itself once [`crate::Git::trust_host_key`] lets the app say yes to exactly this question.
    pub key: Vec<u8>,
    /// The key types known_hosts already holds for this host (the server offers another one), if any.
    pub known_key_types: Vec<String>,
    /// The file [`crate::Git::trust_host_key`] adds the key to: the `UserKnownHostsFile` of the host's ssh_config
    /// block, else `~/.ssh/known_hosts`.
    pub known_hosts_file: PathBuf,
    /// The name the key is written under (`HostKeyAlias`), when it is not `host`.
    pub alias: Option<String>,
    /// `StrictHostKeyChecking yes` (or no user file to write): the key must not be offered for trust; the person has to
    /// add it to known_hosts themselves, or change the setting.
    pub strict: bool,
}

impl std::fmt::Display for UnknownHostKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "The host key of {} is not known yet ({} key, fingerprint {}). {}",
            host_label(&self.host, self.port),
            self.key_type,
            self.fingerprint,
            if self.strict {
                "Your SSH settings (StrictHostKeyChecking yes) allow only keys that are already in known_hosts: add \
                 this one there yourself after checking the fingerprint with the server's owner."
            } else {
                "Check the fingerprint with the server's owner, then trust it to continue."
            }
        )
    }
}

impl std::error::Error for UnknownHostKey {}

/// What the person's own ssh program asks, besides an unknown host key and a passphrase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SshQuestionKind {
    /// The password of `user` on `host`, as ssh names them (a jump server is not the host of the address).
    Password { user: String, host: String },
    /// Anything else: a code, a PIN, a question the server words itself.
    Other,
}

/// The person's own ssh program asked something the app has no answer to. The program was ended and nothing was sent. The
/// answer goes to [`crate::Git::answer_ssh_question_with`], then the operation can be tried again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshQuestion {
    /// The server the person's address names. The answer is for a connection to it only. Empty: nobody connects, a commit
    /// is signed.
    pub host: String,
    pub port: u16,
    pub kind: SshQuestionKind,
    /// The program's words to show: no control characters, cut at a sensible length. A server can have worded them.
    pub text: String,
    /// The words as they were asked: the answer is for them only.
    pub(crate) asked: String,
    /// It was answered, and asked again.
    pub rejected: bool,
}

impl std::fmt::Display for SshQuestion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let server = host_label(&self.host, self.port);
        match &self.kind {
            SshQuestionKind::Other if self.host.is_empty() => {
                write!(f, "Your SSH program asks a question to sign: {}", self.text)
            }
            SshQuestionKind::Password { user, host } => {
                write!(f, "Your SSH program asks for the password of {user}@{host} to connect to {server}.")
            }
            SshQuestionKind::Other => {
                write!(f, "Your SSH program asks a question to connect to {server}: {}", self.text)
            }
        }
    }
}

impl std::error::Error for SshQuestion {}

/// The server's SSH host key differs from the one in known_hosts, or is marked `@revoked` there. The connection is
/// refused and nothing is sent; the app never replaces a known key by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyChanged {
    pub host: String,
    pub port: u16,
    pub key_type: String,
    pub fingerprint: String,
    /// The fingerprints known_hosts holds for this host and key type.
    pub known_fingerprints: Vec<String>,
    pub revoked: bool,
}

impl std::fmt::Display for HostKeyChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let host = host_label(&self.host, self.port);
        if self.revoked {
            write!(
                f,
                "The host key of {host} ({}, {}) is marked as revoked in your known_hosts file. The connection was \
                 refused.",
                self.key_type, self.fingerprint
            )
        } else {
            write!(
                f,
                "The host key of {host} has changed ({} key, now {}). Someone may be intercepting the connection, or \
                 the server was reinstalled. The connection was refused; nothing was sent.",
                self.key_type, self.fingerprint
            )
        }
    }
}

impl std::error::Error for HostKeyChanged {}

/// The server's TLS certificate is not trusted by the system. `der` is the certificate; the person may decide to trust
/// it ([`crate::Git::trust_certificate`], for this host and port).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UntrustedCertificate {
    pub host: String,
    /// The port; the trust is for this host and port.
    pub port: u16,
    /// "SHA256:" and the base64 of the certificate's SHA-256.
    pub fingerprint: String,
    pub der: Vec<u8>,
}

impl std::fmt::Display for UntrustedCertificate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "The certificate of {}:{} is not trusted by this computer (fingerprint {}). The connection was refused.",
            self.host, self.port, self.fingerprint
        )
    }
}

impl std::error::Error for UntrustedCertificate {}

/// A server showed one certificate and, later in the same operation, another. The engine accepts one certificate per
/// operation: the first was accepted (trusted by the system or by the person), the second is refused and nothing was
/// sent over its connection. There is nothing to trust: it is either an attack or a server that rotates its
/// certificate; the person can try again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificateChanged {
    pub host: String,
    pub port: u16,
    /// The certificate that was accepted ("SHA256:...").
    pub accepted: String,
    /// The one that was shown after it.
    pub presented: String,
}

impl std::fmt::Display for CertificateChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let shown = if self.presented.starts_with("SHA256:") {
            format!("the certificate {}", self.presented)
        } else {
            self.presented.clone()
        };
        write!(
            f,
            "{}:{} showed {shown} after {} was accepted. The connection was refused and nothing was sent over it. Try \
             again; if it happens again, the server or the network is not what it was.",
            self.host, self.port, self.accepted
        )
    }
}

impl std::error::Error for CertificateChanged {}

/// The server did not answer in time (it did not accept the connection, or said nothing for the read timeout; see
/// [`crate::Git::set_network_timeouts`]). Nothing was changed. The person can try again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimedOut {
    pub host: String,
    pub port: u16,
}

impl std::fmt::Display for TimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{} did not answer in time. Nothing was changed. Check the address and the network, then try again.",
            self.host, self.port
        )
    }
}

impl std::error::Error for TimedOut {}

/// Why it is not known whether a push arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushEnd {
    /// The person cancelled it.
    Cancelled,
    /// The server (host, port) stopped answering.
    TimedOut(String, u16),
    /// The answer was this HTTP status, which leaves it open: the server behind a gateway may have taken the push. And the
    /// error in full.
    Status(u16, String),
    /// Anything else: what went wrong.
    Interrupted(String),
}

/// A push that ended after the first part of its pack was sent and before the remote said how it went. The remote may have
/// done what was asked, so this is neither [`TimedOut`] nor a cancelled operation, which both mean that nothing was changed.
///
/// The first line is all a status row shows; what follows the empty line is for the details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushUnsure {
    pub end: PushEnd,
    /// The remote's address (no credentials) and the reference the push was for.
    pub url: String,
    pub destination: String,
}

impl std::fmt::Display for PushUnsure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (url, destination) = (&self.url, &self.destination);
        match &self.end {
            PushEnd::Cancelled => write!(f, "Push stopped; it may have reached the remote. Fetch to check.")?,
            PushEnd::TimedOut(host, port) => {
                write!(f, "{host}:{port} stopped answering; the push may have arrived. Fetch to check.")?;
            }
            PushEnd::Status(status, _) => {
                write!(f, "The server answered the push with HTTP {status}; it may have arrived. Fetch to check.")?;
            }
            PushEnd::Interrupted(reason) => {
                let first = reason.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("no reason given");
                write!(f, "Push interrupted; it may have arrived. Fetch to check. ({})", first.trim_end_matches('.'))?;
            }
        }
        write!(f, "\n\nThe push may or may not have reached the remote: ")?;
        match &self.end {
            PushEnd::Status(status, _) => {
                write!(f, "HTTP {status} does not say whether the server, or one behind it, took the push.")?;
            }
            _ => write!(f, "a part of it was sent, and the remote's answer did not arrive.")?,
        }
        write!(f, " Fetch to see where {destination} is now.")?;
        if let PushEnd::Interrupted(reason) | PushEnd::Status(_, reason) = &self.end {
            write!(f, "\n{}", reason.trim())?;
        }
        write!(f, "\nerror: failed to push some refs to '{url}'")
    }
}

impl std::error::Error for PushUnsure {}

/// The server answered with a redirect to another server (another host or port, or a downgrade from https). The
/// engine never follows it: the saved sign-in, the Windows account and any trusted certificate belong to the server the
/// person chose. Nothing was sent to the new address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedirectRefused {
    /// The server the remote's address names (`https://host[:port]`).
    pub from: String,
    /// Where it sent the engine (no user information).
    pub to: String,
}

impl std::fmt::Display for RedirectRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} redirected the request to {}, which is another server. Simple Git Desktop does not follow that, and \
             nothing was sent there. If you trust {}, change the remote's address to it.",
            self.from, self.to, self.to
        )
    }
}

impl std::error::Error for RedirectRefused {}

/// A setting or a situation the built-in engine refuses on purpose (not a gap that will close): the message names the
/// setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkRefused {
    /// The setting, such as "http.sslVerify" or "ProxyJump".
    pub setting: String,
    pub message: String,
}

impl std::fmt::Display for NetworkRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for NetworkRefused {}

pub(crate) fn host_label(host: &str, port: u16) -> String {
    if port == 22 { host.to_string() } else { format!("{host}:{port}") }
}

fn find<T: std::error::Error + 'static>(error: &anyhow::Error) -> Option<&T> {
    error.chain().find_map(|cause| cause.downcast_ref::<T>())
}

/// The [`NeedsSignIn`] inside `error`, if that is what it is.
pub fn needs_sign_in(error: &anyhow::Error) -> Option<&NeedsSignIn> {
    find(error)
}

/// The [`PushUnsure`] inside `error`, if that is what it is.
pub fn push_unsure(error: &anyhow::Error) -> Option<&PushUnsure> {
    find(error)
}

/// The [`NeedsPassphrase`] inside `error`, if that is what it is.
pub fn needs_passphrase(error: &anyhow::Error) -> Option<&NeedsPassphrase> {
    find(error)
}

/// The [`UnknownHostKey`] inside `error`, if that is what it is.
pub fn unknown_host_key(error: &anyhow::Error) -> Option<&UnknownHostKey> {
    find(error)
}

/// The [`SshQuestion`] inside `error`, if that is what it is.
pub fn ssh_question(error: &anyhow::Error) -> Option<&SshQuestion> {
    find(error)
}

/// The [`HostKeyChanged`] inside `error`, if that is what it is.
pub fn host_key_changed(error: &anyhow::Error) -> Option<&HostKeyChanged> {
    find(error)
}

/// The [`UntrustedCertificate`] inside `error`, if that is what it is.
pub fn untrusted_certificate(error: &anyhow::Error) -> Option<&UntrustedCertificate> {
    find(error)
}

/// The [`CertificateChanged`] inside `error`, if that is what it is.
pub fn certificate_changed(error: &anyhow::Error) -> Option<&CertificateChanged> {
    find(error)
}

/// The [`TimedOut`] inside `error`, if that is what it is.
pub fn timed_out(error: &anyhow::Error) -> Option<&TimedOut> {
    find(error)
}

/// The [`RedirectRefused`] inside `error`, if that is what it is.
pub fn redirect_refused(error: &anyhow::Error) -> Option<&RedirectRefused> {
    find(error)
}

/// The [`NetworkRefused`] inside `error`, if that is what it is.
pub fn network_refused(error: &anyhow::Error) -> Option<&NetworkRefused> {
    find(error)
}

pub(crate) fn refused(setting: impl Into<String>, message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(NetworkRefused { setting: setting.into(), message: message.into() })
}
