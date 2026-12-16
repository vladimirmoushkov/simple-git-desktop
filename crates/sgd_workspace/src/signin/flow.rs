//! One flow for every remote operation (clone, fetch, push, force-with-lease, the remote test in Repository
//! settings, later submodules).
//!
//! The operation runs on its worker. When it ends with one of the engine's typed errors, the flow shows the matching
//! dialog (opened in the same frame, over a dialog that is open), gives the answer to the engine and runs the
//! operation again. Cancel ends the operation as cancelled. A second refusal shows the dialog again with the reason.
//! Nothing is retried on its own: every new attempt follows an answer the person typed or confirmed, so a refused
//! password is never sent twice without them, and an account cannot be locked by the app.
//!
//! After every dialog the caller's `still_valid` runs again (the same checkout is open, nothing else is writing); if
//! it says no, the answer is dropped unused and the operation ends as cancelled with `CheckoutChanged`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{AppContext as _, AsyncApp, Entity};
use sgd_core::{Cancel, is_cancelled};

use super::dialogs::{
    CertificateDialog, CredentialsDialog, HostKeyChangedDialog, PassphraseDialog, UnknownHostDialog,
    WindowsAccountDialog,
};
use super::engine::SignInEngine;
use super::request::{SignInAnswer, SignInRequest};
use crate::dialogs::{Completion, DialogModel, DialogService};
use crate::platform::OsFamily;
use crate::settings::SettingsStore;

/// The most questions one operation asks. Each is answered by a person, so this only stops a loop where an answer
/// cannot be applied.
pub const MAX_PROMPTS: usize = 8;

/// The checkout changed (another one was opened, or something else started writing) while a dialog was open.
#[derive(Debug)]
pub struct CheckoutChanged;

impl std::fmt::Display for CheckoutChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The checkout changed while the sign-in was open, so the operation was not continued.")
    }
}

impl std::error::Error for CheckoutChanged {}

/// What the person did with a dialog.
enum Asked {
    Answer(SignInAnswer),
    Dismissed,
    /// A dialog with nothing to answer (the server's key changed) was read and closed.
    Informed,
}

/// Runs operations with the sign-in dialogs around them.
pub struct SignInFlow {
    engine: Arc<dyn SignInEngine>,
    dialogs: Entity<DialogService>,
    settings: Option<Entity<SettingsStore>>,
    os: OsFamily,
    warnings: Rc<RefCell<Vec<String>>>,
}

impl SignInFlow {
    pub fn new(
        engine: Arc<dyn SignInEngine>,
        dialogs: Entity<DialogService>,
        settings: Option<Entity<SettingsStore>>,
        os: OsFamily,
    ) -> Self {
        SignInFlow { engine, dialogs, settings, os, warnings: Rc::default() }
    }

    /// What went wrong beside the operation (a sign-in that could not be saved), once, for a notice.
    pub fn take_warnings(&self) -> Vec<String> {
        std::mem::take(&mut self.warnings.borrow_mut())
    }

    /// Runs `attempt` until it succeeds or fails with something that is not a question for the person. `cancel` is the
    /// operation's token: Cancel in a dialog cancels it, so the operation ends as cancelled.
    pub async fn run<T>(
        &self,
        cancel: &Cancel,
        still_valid: &dyn Fn(&mut AsyncApp) -> bool,
        cx: &mut AsyncApp,
        mut attempt: impl AsyncFnMut(&mut AsyncApp) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let mut prompts = 0;
        loop {
            let error = match attempt(cx).await {
                Ok(value) => return Ok(value),
                Err(error) => error,
            };
            if is_cancelled(&error) || cancel.is_cancelled() {
                return Err(error);
            }
            let Some(request) = self.engine.classify(&error) else { return Err(error) };
            if prompts >= MAX_PROMPTS {
                return Err(error);
            }
            prompts += 1;
            match self.ask(&request, cx).await {
                Asked::Informed => return Err(error),
                Asked::Dismissed => {
                    cancel.cancel();
                    return Err(anyhow::Error::new(sgd_core::Cancelled));
                }
                Asked::Answer(answer) => {
                    if !still_valid(cx) {
                        drop(answer);
                        cancel.cancel();
                        return Err(anyhow::Error::new(CheckoutChanged));
                    }
                    let (engine, applied_request) = (self.engine.clone(), request.clone());
                    let applied = cx.background_executor().spawn(async move { engine.apply(&applied_request, answer) });
                    if let Some(warning) = applied.await? {
                        self.warnings.borrow_mut().push(warning);
                    }
                    self.remember(&request, cx);
                }
            }
        }
    }

    /// Keeps the decisions that outlive the session: the servers approved for the Windows account and the
    /// certificates trusted (host, port, fingerprint).
    fn remember(&self, request: &SignInRequest, cx: &mut AsyncApp) {
        let Some(store) = &self.settings else { return };
        match request {
            SignInRequest::WindowsAccount(prompt) => {
                let host = prompt.host.clone();
                store.update(cx, |store, cx| store.update_in(cx, |settings| settings.approve_windows_sign_in(&host)));
            }
            SignInRequest::Certificate(prompt) => {
                let (host, port, fingerprint) =
                    (prompt.host.clone(), prompt.port.unwrap_or(443), prompt.fingerprint.clone());
                store.update(cx, |store, cx| {
                    store.update_in(cx, |settings| settings.trust_server(&host, port, &fingerprint))
                });
            }
            _ => {}
        }
    }

    async fn ask(&self, request: &SignInRequest, cx: &mut AsyncApp) -> Asked {
        let engine = self.engine.clone();
        let os = self.os;
        let dialogs = self.dialogs.clone();
        match request {
            SignInRequest::UnknownHostKey(prompt) => {
                let dialog = cx.new(|_| UnknownHostDialog::new(prompt.clone()));
                if !show(&dialogs, &dialog, cx).await {
                    return Asked::Dismissed;
                }
                Asked::Answer(SignInAnswer::TrustHostKey)
            }
            SignInRequest::HostKeyChanged(prompt) => {
                let dialog = cx.new(|_| HostKeyChangedDialog::new(prompt.clone()));
                show(&dialogs, &dialog, cx).await;
                Asked::Informed
            }
            SignInRequest::Passphrase(prompt) => {
                let dialog = cx.new(|_| PassphraseDialog::new(prompt.clone()));
                if !show(&dialogs, &dialog, cx).await {
                    return Asked::Dismissed;
                }
                Asked::Answer(SignInAnswer::Passphrase(dialog.update(cx, |dialog, _| dialog.take_secret())))
            }
            SignInRequest::Credentials(prompt) => {
                let can_save = engine.can_save_credentials();
                let dialog = cx.new(|_| CredentialsDialog::new(prompt.clone(), can_save, os));
                if !show(&dialogs, &dialog, cx).await {
                    return Asked::Dismissed;
                }
                let (username, secret, save) = dialog.update(cx, |dialog, _| dialog.take_answer());
                Asked::Answer(SignInAnswer::Credentials { username, secret, save })
            }
            SignInRequest::WindowsAccount(prompt) => {
                let dialog = cx.new(|_| WindowsAccountDialog::new(prompt.clone()));
                if !show(&dialogs, &dialog, cx).await {
                    return Asked::Dismissed;
                }
                Asked::Answer(SignInAnswer::ApproveWindowsAccount)
            }
            SignInRequest::Certificate(prompt) => {
                let dialog = cx.new(|_| CertificateDialog::new(prompt.clone()));
                if !show(&dialogs, &dialog, cx).await {
                    return Asked::Dismissed;
                }
                Asked::Answer(SignInAnswer::TrustCertificate)
            }
        }
    }
}

/// Shows the dialog over whatever is open, in this frame, and waits for it to close.
fn show<D: DialogModel>(
    dialogs: &Entity<DialogService>,
    dialog: &Entity<D>,
    cx: &mut AsyncApp,
) -> impl std::future::Future<Output = bool> + use<D> {
    let completion: Completion = dialogs.update(cx, |dialogs, cx| dialogs.show_over(dialog.clone(), cx));
    completion
}
