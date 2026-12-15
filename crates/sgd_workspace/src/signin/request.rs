//! What the network engine asks the person, and what the person answers. Plain data: nothing here names an engine
//! type, so the dialogs, the flow and their tests never depend on the engine (`adapter.rs` is the only file that
//! does, and `FakeEngine` stands in for it in tests and renders).

use std::any::Any;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use crate::secret::Secret;

/// The engine's own value for a request, handed back unchanged when the answer is applied (the engine knows what it
/// asked). Opaque to everything else.
#[derive(Clone)]
pub struct EngineToken(Arc<dyn Any + Send + Sync>);

impl EngineToken {
    pub fn new<T: Any + Send + Sync>(value: T) -> Self {
        EngineToken(Arc::new(value))
    }

    /// For tests and the fake: nothing to remember.
    pub fn none() -> Self {
        EngineToken::new(())
    }

    pub fn get<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.0.downcast_ref::<T>()
    }
}

impl fmt::Debug for EngineToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EngineToken")
    }
}

/// An SSH server whose key is not in known_hosts.
#[derive(Debug, Clone)]
pub struct UnknownHostPrompt {
    pub host: String,
    pub port: u16,
    pub key_type: String,
    /// "SHA256:" and the base64 text, as `ssh-keygen -l` and GitHub show it.
    pub fingerprint: String,
    /// Key types known_hosts already holds for this host (a different type is a reason to look closer).
    pub known_key_types: Vec<String>,
    pub known_hosts_file: PathBuf,
    pub token: EngineToken,
}

/// An SSH server whose key differs from known_hosts, or is marked revoked there. There is no way on.
#[derive(Debug, Clone)]
pub struct HostKeyChangedPrompt {
    pub host: String,
    pub port: u16,
    pub key_type: String,
    pub fingerprint: String,
    pub known_fingerprints: Vec<String>,
    pub revoked: bool,
    /// The file to edit, when the engine knows it.
    pub known_hosts_file: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct PassphrasePrompt {
    pub key_path: PathBuf,
    /// A passphrase was given and the key still did not open.
    pub rejected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialsReason {
    NothingStored,
    /// A sign-in was sent and the server refused it.
    Rejected,
}

/// An HTTPS server wants a user name and a password or token.
#[derive(Debug, Clone)]
pub struct CredentialsPrompt {
    pub url: String,
    pub host: String,
    pub username: Option<String>,
    pub reason: CredentialsReason,
}

/// A server that asks for the Windows account (NTLM, Negotiate).
#[derive(Debug, Clone)]
pub struct WindowsAccountPrompt {
    pub host: String,
}

/// A TLS certificate the system does not trust.
#[derive(Debug, Clone)]
pub struct CertificatePrompt {
    pub host: String,
    pub port: Option<u16>,
    pub fingerprint: String,
    pub token: EngineToken,
}

/// One question for the person. Each is a dialog.
#[derive(Debug, Clone)]
pub enum SignInRequest {
    UnknownHostKey(UnknownHostPrompt),
    HostKeyChanged(HostKeyChangedPrompt),
    Passphrase(PassphrasePrompt),
    Credentials(CredentialsPrompt),
    WindowsAccount(WindowsAccountPrompt),
    Certificate(CertificatePrompt),
}

impl SignInRequest {
    /// The server the question is about, for the persisted decisions and the status text.
    pub fn host(&self) -> Option<&str> {
        match self {
            SignInRequest::UnknownHostKey(p) => Some(&p.host),
            SignInRequest::HostKeyChanged(p) => Some(&p.host),
            SignInRequest::Credentials(p) => Some(&p.host),
            SignInRequest::WindowsAccount(p) => Some(&p.host),
            SignInRequest::Certificate(p) => Some(&p.host),
            SignInRequest::Passphrase(_) => None,
        }
    }
}

/// The answer. It owns its secret, which is overwritten when the answer is dropped.
pub enum SignInAnswer {
    TrustHostKey,
    Passphrase(Secret),
    Credentials { username: String, secret: Secret, save: bool },
    ApproveWindowsAccount,
    TrustCertificate,
}

/// Prints the kind of answer only: a secret never reaches a log through `{:?}`.
impl fmt::Debug for SignInAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SignInAnswer::TrustHostKey => "SignInAnswer::TrustHostKey",
            SignInAnswer::Passphrase(_) => "SignInAnswer::Passphrase(..)",
            SignInAnswer::Credentials { .. } => "SignInAnswer::Credentials(..)",
            SignInAnswer::ApproveWindowsAccount => "SignInAnswer::ApproveWindowsAccount",
            SignInAnswer::TrustCertificate => "SignInAnswer::TrustCertificate",
        })
    }
}
