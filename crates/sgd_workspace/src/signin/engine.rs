//! The seam between the sign-in flow and the network engine. The flow and the dialogs know only this trait; the
//! engine is behind it in `adapter.rs` (the only file that calls it), and `FakeEngine` stands in for it in tests and
//! renders: no network, no credential store, no known_hosts.

use super::request::{CredentialsPrompt, SignInAnswer, SignInRequest};

/// What the flow needs from the engine. Blocking: `apply` runs on a worker.
pub trait SignInEngine: Send + Sync {
    /// Finds out whether `error` is a question for the person; `None` for any other failure.
    fn classify(&self, error: &anyhow::Error) -> Option<SignInRequest>;

    /// Whether a sign-in can be kept in the system's store. The dialog offers "Save in ..." only when it can.
    fn can_save_credentials(&self) -> bool;

    /// Gives the engine the person's answer to `request`. A secret is used for this call only. A sign-in is kept for
    /// this session only here: saving it is `save_accepted`, and happens after the server accepted it.
    fn apply(&self, request: &SignInRequest, answer: SignInAnswer) -> anyhow::Result<Option<String>>;

    /// Ends the sign-in of `username` that was typed for `prompt`, after the operation: with `save` it goes into the
    /// system's store when the server accepted it (for the repository alone where the answer said so); without, or after an
    /// operation that did not succeed, what was typed for that operation alone may be forgotten. `Ok(Some(text))` is a notice
    /// (nothing could be written, the sign-in is kept until the app closes); an `Err` is a failed save, which the caller shows
    /// as a notice and never as a failed operation.
    fn save_accepted(
        &self,
        prompt: &CredentialsPrompt,
        username: &str,
        save: bool,
        operation_succeeded: bool,
    ) -> anyhow::Result<Option<String>>;

    /// Takes back an approval of the Windows account (`origin` as `WindowsAccountPrompt::origin`): the person removed
    /// it in Settings, and it must stop working in the running app, not only after a restart.
    fn forget_windows_account(&self, origin: &str);

    /// Takes back the certificate trusted for `host` and `port` (same reason).
    fn forget_certificate(&self, host: &str, port: u16);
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
        /// The sign-ins `save_accepted` was asked to save: (address, user name).
        pub saved: Mutex<Vec<(String, String)>>,
        /// For every `save_accepted` call, whether the operation had succeeded.
        pub save_calls: Mutex<Vec<bool>>,
        /// Makes `save_accepted` fail with this text, or come back with it as a notice (`save_notice`).
        pub save_error: Mutex<Option<String>>,
        pub save_notice: Mutex<Option<String>>,
        /// Makes `save_accepted` say the server never accepted the sign-in: nothing is saved, the notice is returned.
        pub not_accepted: Mutex<bool>,
        /// What the person took back in Settings: `windows:<origin>` and `certificate:<host>:<port>`.
        pub forgotten: Mutex<Vec<String>>,
        /// Every call, in order, for tests that check what happens before what.
        pub events: Mutex<Vec<String>>,
    }

    impl FakeEngine {
        pub fn new(can_save: bool) -> Self {
            FakeEngine { can_save, ..Default::default() }
        }

        pub fn applied(&self) -> Vec<Applied> {
            self.applied.lock().expect("not poisoned").clone()
        }

        pub fn saved(&self) -> Vec<(String, String)> {
            self.saved.lock().expect("not poisoned").clone()
        }

        pub fn forgotten(&self) -> Vec<String> {
            self.forgotten.lock().expect("not poisoned").clone()
        }

        pub fn events(&self) -> Vec<String> {
            self.events.lock().expect("not poisoned").clone()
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
                SignInAnswer::SshAnswer(secret) => {
                    applied.kind = "ssh-answer";
                    applied.secret = Some(secret.expose().to_string());
                }
                SignInAnswer::Credentials { username, secret, save, .. } => {
                    applied.kind = "credentials";
                    applied.username = Some(username);
                    applied.secret = Some(secret.expose().to_string());
                    applied.save = save;
                }
                SignInAnswer::ApproveWindowsAccount => applied.kind = "windows-account",
                SignInAnswer::TrustCertificate => applied.kind = "certificate",
            }
            self.events.lock().expect("not poisoned").push(format!("apply {}", applied.kind));
            self.applied.lock().expect("not poisoned").push(applied);
            Ok(self.warning.lock().expect("not poisoned").clone())
        }

        fn save_accepted(
            &self,
            prompt: &CredentialsPrompt,
            username: &str,
            save: bool,
            operation_succeeded: bool,
        ) -> anyhow::Result<Option<String>> {
            if !save {
                self.events.lock().expect("not poisoned").push("forget".to_string());
                return Ok(None);
            }
            self.events.lock().expect("not poisoned").push("save".to_string());
            self.save_calls.lock().expect("not poisoned").push(operation_succeeded);
            if let Some(text) = self.save_error.lock().expect("not poisoned").clone() {
                anyhow::bail!(text);
            }
            if *self.not_accepted.lock().expect("not poisoned") {
                return Ok(Some("The sign-in was not saved: the server did not accept it in this operation.".into()));
            }
            self.saved.lock().expect("not poisoned").push((prompt.url.clone(), username.to_string()));
            Ok(self.save_notice.lock().expect("not poisoned").clone())
        }

        fn forget_windows_account(&self, origin: &str) {
            self.forgotten.lock().expect("not poisoned").push(format!("windows:{origin}"));
        }

        fn forget_certificate(&self, host: &str, port: u16) {
            self.forgotten.lock().expect("not poisoned").push(format!("certificate:{host}:{port}"));
        }
    }
}
