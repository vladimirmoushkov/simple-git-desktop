//! The seam between the sign-in flow and the network engine. The flow and the dialogs know only this trait; the
//! engine is behind it in `adapter.rs` (the only file that calls it), and `FakeEngine` stands in for it in tests and
//! renders: no network, no credential store, no known_hosts.

use super::request::{SignInAnswer, SignInRequest};

/// What the flow needs from the engine. Blocking: `apply` runs on a worker.
pub trait SignInEngine: Send + Sync {
    /// Finds out whether `error` is a question for the person; `None` for any other failure.
    fn classify(&self, error: &anyhow::Error) -> Option<SignInRequest>;

    /// Whether a sign-in can be kept in the system's store. The dialog offers "Save in ..." only when it can.
    fn can_save_credentials(&self) -> bool;

    /// Gives the engine the person's answer to `request`. A secret is used for this call only. A failed save of a
    /// sign-in is not an error (the session still has it): it comes back as a warning to show.
    fn apply(&self, request: &SignInRequest, answer: SignInAnswer) -> anyhow::Result<Option<String>>;
}

/// A stand-in engine for tests and renders. Requests travel as errors (`FakeRequest`); answers are recorded.
#[cfg(any(test, feature = "test-support"))]
pub use fake::{Applied, FakeEngine, FakeRequest};

#[cfg(any(test, feature = "test-support"))]
mod fake {
    use std::sync::Mutex;

    use super::*;

    /// A request as an error, so a fake operation can fail with it.
    #[derive(Debug)]
    pub struct FakeRequest(pub SignInRequest);

    impl std::fmt::Display for FakeRequest {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "the server needs an answer ({})", self.0.host().unwrap_or("a key"))
        }
    }

    impl std::error::Error for FakeRequest {}

    /// One answer the fake received. `secret` is the text, for tests that check what reached the engine.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Applied {
        pub kind: &'static str,
        pub host: Option<String>,
        pub username: Option<String>,
        pub secret: Option<String>,
        pub save: bool,
    }

    #[derive(Default)]
    pub struct FakeEngine {
        pub applied: Mutex<Vec<Applied>>,
        pub can_save: bool,
        /// Makes `apply` fail with this text.
        pub fail_apply: Mutex<Option<String>>,
        /// Makes `apply` of a sign-in come back with this warning.
        pub warning: Mutex<Option<String>>,
    }

    impl FakeEngine {
        pub fn new(can_save: bool) -> Self {
            FakeEngine { can_save, ..Default::default() }
        }

        pub fn applied(&self) -> Vec<Applied> {
            self.applied.lock().expect("not poisoned").clone()
        }
    }

    impl SignInEngine for FakeEngine {
        fn classify(&self, error: &anyhow::Error) -> Option<SignInRequest> {
            error.chain().find_map(|cause| cause.downcast_ref::<FakeRequest>()).map(|request| request.0.clone())
        }

        fn can_save_credentials(&self) -> bool {
            self.can_save
        }

        fn apply(&self, request: &SignInRequest, answer: SignInAnswer) -> anyhow::Result<Option<String>> {
            if let Some(text) = self.fail_apply.lock().expect("not poisoned").clone() {
                anyhow::bail!(text);
            }
            let mut applied = Applied {
                kind: "",
                host: request.host().map(str::to_string),
                username: None,
                secret: None,
                save: false,
            };
            match answer {
                SignInAnswer::TrustHostKey => applied.kind = "host-key",
                SignInAnswer::Passphrase(secret) => {
                    applied.kind = "passphrase";
                    applied.secret = Some(secret.expose().to_string());
                }
                SignInAnswer::Credentials { username, secret, save } => {
                    applied.kind = "credentials";
                    applied.username = Some(username);
                    applied.secret = Some(secret.expose().to_string());
                    applied.save = save;
                }
                SignInAnswer::ApproveWindowsAccount => applied.kind = "windows-account",
                SignInAnswer::TrustCertificate => applied.kind = "certificate",
            }
            self.applied.lock().expect("not poisoned").push(applied);
            Ok(self.warning.lock().expect("not poisoned").clone())
        }
    }
}
