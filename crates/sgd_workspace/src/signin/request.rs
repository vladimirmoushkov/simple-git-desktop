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
    /// The name the key is written under (`HostKeyAlias`), when it is not the host.
    pub alias: Option<String>,
    /// The SSH settings do not let this app add a server to known_hosts (`StrictHostKeyChecking yes`): there is nothing to
    /// trust here, the person adds the key to the file themselves or changes the setting.
    pub strict: bool,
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
    /// The key signs a commit: the passphrase is for this operation only.
    pub signing: bool,
}

/// What the person's own ssh program asks, besides a host key and a passphrase.
#[derive(Debug, Clone)]
pub struct SshQuestionPrompt {
    /// The server the remote's address names. Empty for a program that signs.
    pub host: String,
    pub port: u16,
    /// The user and the host whose password ssh asks for, as ssh names them; None: any other question.
    pub password: Option<(String, String)>,
    /// The program's own words. A server can have written them.
    pub text: String,
    /// It was answered, and asked again.
    pub rejected: bool,
    pub token: EngineToken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialsReason {
    NothingStored,
    /// A sign-in was sent and the server refused it.
    Rejected,
    /// A clone: the server answered 404 to a request that carried a sign-in.
    NotShown,
    /// A clone: the server answered 403 to a request that carried a sign-in.
    NotAllowed,
}

impl CredentialsReason {
    /// The sign-in that was sent is good, but does not open this repository.
    pub fn is_for_another_account(self) -> bool {
        matches!(self, CredentialsReason::NotShown | CredentialsReason::NotAllowed)
    }
}

/// Where the sign-in of a question would be kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum CredentialsPlace {
    /// Saved for the server.
    #[default]
    Server,
    /// A clone: for the server, or for the repository alone. `fixed`: only the latter is possible.
    /// `offered`: there is a store to save in.
    Choice { repository: String, fixed: bool, offered: bool },
    /// The repository is kept apart.
    Repository { repository: String },
    /// Nowhere: the Git settings switch saved sign-ins off for the address. It is in memory for this repository alone.
    NotSaved { repository: String },
}

impl CredentialsPlace {
    /// The repository that the sign-in can be, or is, kept for alone.
    pub fn repository(&self) -> Option<&str> {
        match self {
            CredentialsPlace::Server => None,
            CredentialsPlace::Choice { repository, .. }
            | CredentialsPlace::Repository { repository }
            | CredentialsPlace::NotSaved { repository } => Some(repository),
        }
    }
}

/// What a question of the engine says beside the reason.
#[derive(Debug, Clone, Default)]
pub struct CredentialsExtras {
    pub place: CredentialsPlace,
    /// The accounts saved for the server (a clone whose address names nobody), without the one that was just sent for
    /// `NotShown` and `NotAllowed`.
    pub other_accounts: Vec<String>,
    /// A sentence about a credential helper of the Git settings that is not run.
    pub helper_note: Option<String>,
    /// What the operation says when the person gives no other sign-in.
    pub failure: Option<String>,
    pub in_a_clone: bool,
    /// The engine's own question, for the answer.
    pub need: Option<EngineToken>,
}

/// An HTTPS server wants a user name and a password or token.
#[derive(Debug, Clone)]
pub struct CredentialsPrompt {
    pub url: String,
    pub host: String,
    pub username: Option<String>,
    pub reason: CredentialsReason,
    /// The refused sign-in is one saved in the system's store: the dialog offers to replace it.
    pub saved_refused: bool,
    /// The address names the user, so no other name can sign in: the user name is shown and cannot be changed.
    pub username_locked: bool,
    /// Set when the sign-in is for large files (Git LFS) and not for the commits: the person may have signed in for the
    /// same remote a moment ago.
    pub large_files: Option<LargeFilesServer>,
    /// A header the person set that was not sent to this server: the engine's sentence, which never holds the header.
    pub header_kept_back: Option<String>,
    pub extras: CredentialsExtras,
}

/// Which server asks for the large files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LargeFilesServer {
    /// The one the remote or the person's own settings lead to.
    Expected,
    /// The remote's own, asked over HTTPS where the remote is reached by SSH.
    OverHttpsForSsh,
    /// Another one, which the repository's `.lfsconfig` names: a stranger's choice, so the dialog warns and does not
    /// start on "Sign in".
    NamedByRepository,
}

/// A server that asks for the Windows account (NTLM, Negotiate).
#[derive(Debug, Clone)]
pub struct WindowsAccountPrompt {
    pub host: String,
    /// What the approval is for and kept by: `https://host[:port]` (scheme, host and port).
    pub origin: String,
    /// The server also takes a user name and password (NTLM): the question about the account offers that too, and this
    /// is what it then asks.
    pub password: Option<CredentialsPrompt>,
}

/// A server sent the app to another server; the app does not follow, and nothing was sent there.
#[derive(Debug, Clone)]
pub struct RedirectPrompt {
    /// The server the remote's address names.
    pub from: String,
    /// The address it sent the app to.
    pub to: String,
}

/// A TLS certificate the system does not trust.
#[derive(Debug, Clone)]
pub struct CertificatePrompt {
    pub host: String,
    pub port: Option<u16>,
    pub fingerprint: String,
    /// The fingerprint of the certificate the person trusted for this server earlier, when there is one (the flow fills
    /// it in from the settings): trusting this one replaces it.
    pub replaces: Option<String>,
    pub token: EngineToken,
}

/// One question for the person. Each is a dialog.
#[derive(Debug, Clone)]
pub enum SignInRequest {
    UnknownHostKey(UnknownHostPrompt),
    HostKeyChanged(HostKeyChangedPrompt),
    /// Nothing to answer: the server moved the app elsewhere (shown as a notice with what to change).
    RedirectRefused(RedirectPrompt),
    Passphrase(PassphrasePrompt),
    SshQuestion(SshQuestionPrompt),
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
            SignInRequest::RedirectRefused(_) => None,
            SignInRequest::Credentials(p) => Some(&p.host),
            SignInRequest::WindowsAccount(p) => Some(&p.host),
            SignInRequest::Certificate(p) => Some(&p.host),
            SignInRequest::SshQuestion(p) => (!p.host.is_empty()).then_some(p.host.as_str()),
            SignInRequest::Passphrase(_) => None,
        }
    }
}

/// The answer. It owns its secret, which is overwritten when the answer is dropped.
pub enum SignInAnswer {
    TrustHostKey,
    Passphrase(Secret),
    /// The answer to a question of the ssh program.
    SshAnswer(Secret),
    Credentials {
        username: String,
        secret: Secret,
        save: bool,
        /// For the repository alone, and not for the server.
        only_here: bool,
    },
    ApproveWindowsAccount,
    TrustCertificate,
}

/// Prints the kind of answer only: a secret never reaches a log through `{:?}`.
impl fmt::Debug for SignInAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SignInAnswer::TrustHostKey => "SignInAnswer::TrustHostKey",
            SignInAnswer::Passphrase(_) => "SignInAnswer::Passphrase(..)",
            SignInAnswer::SshAnswer(_) => "SignInAnswer::SshAnswer(..)",
            SignInAnswer::Credentials { .. } => "SignInAnswer::Credentials(..)",
            SignInAnswer::ApproveWindowsAccount => "SignInAnswer::ApproveWindowsAccount",
            SignInAnswer::TrustCertificate => "SignInAnswer::TrustCertificate",
        })
    }
}
