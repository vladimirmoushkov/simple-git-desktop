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
    /// The server asks for the Windows account (NTLM or Negotiate) and the person has not approved that for this
    /// server.
    WindowsAccountNotApproved,
}

/// The server wants a user name and a password or token, and the app has none it may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsSignIn {
    /// The remote's address as the transport saw it (no credentials).
    pub url: String,
    pub host: String,
    /// The user name the address or the saved sign-in carries, if any.
    pub username: Option<String>,
    pub reason: SignInReason,
    /// The refused sign-in is one saved in the system's store (so the person can replace it or forget it); false for
    /// one typed in this session and for every reason but `Rejected`.
    pub saved_refused: bool,
    /// The address itself names the user: only that account can sign in, so the user name is not for the person to
    /// change (a sign-in of another name would never be offered).
    pub username_locked: bool,
    /// The server also takes a user name and password (NTLM does, besides the Windows account): a question about the
    /// Windows account can offer that too.
    pub password_allowed: bool,
}

impl std::fmt::Display for NeedsSignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.reason {
            SignInReason::NothingStored => {
                write!(f, "Sign in to {} to continue. No saved sign-in was found for {}.", self.host, self.url)
            }
            SignInReason::Rejected => match &self.username {
                Some(user) => write!(f, "{} did not accept the sign-in for {user}. Sign in again.", self.host),
                None => write!(f, "{} did not accept the saved sign-in. Sign in again.", self.host),
            },
            SignInReason::WindowsAccountNotApproved => write!(
                f,
                "{} asks for your Windows account. Approve signing in to this server with your Windows account to \
                 continue.",
                self.host
            ),
        }
    }
}

impl std::error::Error for NeedsSignIn {}

/// The private key is protected by a passphrase the app does not have (or the one it has is wrong).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsPassphrase {
    pub key_path: PathBuf,
    /// True when a passphrase was given and the key still did not open.
    pub rejected: bool,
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
    /// The key as it is written in a known_hosts line (the wire format).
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

/// The [`NeedsPassphrase`] inside `error`, if that is what it is.
pub fn needs_passphrase(error: &anyhow::Error) -> Option<&NeedsPassphrase> {
    find(error)
}

/// The [`UnknownHostKey`] inside `error`, if that is what it is.
pub fn unknown_host_key(error: &anyhow::Error) -> Option<&UnknownHostKey> {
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
