//! Signing in to remotes: the questions the network engine asks (an unknown SSH server, a passphrase, a user name and
//! password or token, the Windows account, an untrusted certificate, a server that moved the app elsewhere), the dialogs that ask them, and the one flow that
//! runs every remote operation around them.
//!
//! | File | What it is |
//! | --- | --- |
//! | `request.rs` | The questions and answers as plain data (`SignInRequest`, `SignInAnswer`). |
//! | `engine.rs` | `SignInEngine`, the seam to the network engine, and `FakeEngine` for tests and renders. |
//! | `adapter.rs` | The only file that calls the engine (`CoreEngine`). |
//! | `dialogs.rs` | The dialogs' models. The views are `sgd_app::dialogs::signin_views`. |
//! | `flow.rs` | `SignInFlow::run`: the operation, the dialog, the answer, the next attempt. |
//! | `signing_question.rs` | The questions of a signing program, asked while the operation waits. |
//!
//! Secrets never leave a `Secret` (`crate::secret`): not in settings, logs, traces, errors, `Debug` output, tooltips or
//! accessibility text.

pub mod adapter;
mod asking;
pub mod dialogs;
pub mod engine;
pub mod flow;
pub mod request;
pub mod signing_question;
#[cfg(test)]
mod tests;

pub(crate) use asking::run_asking;
pub use dialogs::{
    CertificateDialog, CredentialsDialog, GITHUB_TOKEN_PAGE, HostKeyChangedDialog, PassphraseDialog,
    RedirectRefusedDialog, SshQuestionDialog, UnknownHostDialog, WindowsAccountDialog,
};
pub use engine::SignInEngine;
#[cfg(any(test, feature = "test-support"))]
pub use engine::{Applied, FakeEngine, FakeRequest};
pub use flow::{CheckoutChanged, MAX_PROMPTS, SignInFlow};

/// Hands out the sign-in side of the engine of a `Git` (tests and renders hand out a fake).
pub type SignInEngines = std::rc::Rc<dyn Fn(&sgd_core::Git) -> std::sync::Arc<dyn SignInEngine>>;
pub use request::{
    CertificatePrompt, CredentialsExtras, CredentialsPlace, CredentialsPrompt, CredentialsReason, EngineToken,
    HostKeyChangedPrompt, LargeFilesServer, PassphrasePrompt, RedirectPrompt, SignInAnswer, SignInRequest,
    SshQuestionPrompt, UnknownHostPrompt, WindowsAccountPrompt,
};
