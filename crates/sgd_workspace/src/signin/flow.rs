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
//! it says no, the answer is dropped unused and the operation ends as cancelled with `CheckoutChanged`. If the
//! operation was cancelled while the dialog was open, the answer is dropped unused too: nothing is applied and nothing
//! is remembered.
//!
//! A sign-in typed with "Save" ticked is saved only after the server accepted it (the operation succeeded), under the
//! address the server asked about. A save that fails is a notice (`take_warnings`), never a failed operation.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{AppContext as _, AsyncApp, Entity};
use sgd_core::{Cancel, is_cancelled};

use super::dialogs::{
    CertificateDialog, CredentialsDialog, HostKeyChangedDialog, PassphraseDialog, RedirectRefusedDialog,
    SshQuestionDialog, UnknownHostDialog, WindowsAccountDialog,
};
use super::engine::SignInEngine;
use super::request::{CredentialsPlace, CredentialsPrompt, SignInAnswer, SignInRequest};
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

/// A typed sign-in that waits for the end of the operation.
struct Pending {
    prompt: CredentialsPrompt,
    username: String,
    save: bool,
    only_here: bool,
}

impl Pending {
    /// Whether `prompt` asks about the same server, for the same repository where the sign-in can be kept for one.
    fn is_about(&self, prompt: &CredentialsPrompt) -> bool {
        let server = |url: &str| sgd_core::origin_of(url).unwrap_or_else(|| url.to_string());
        server(&self.prompt.url) == server(&prompt.url)
            && self.prompt.extras.place.repository() == prompt.extras.place.repository()
    }
}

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

    /// Whether this failure would open a question: what a caller that has nobody left to ask looks at.
    pub fn would_ask(&self, error: &anyhow::Error) -> bool {
        self.engine.classify(error).is_some()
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
        // the answers that wait for the end of the operation: whatever ends it, the engine hears of each. One operation can
        // ask about several servers, such as that of its large files beside the remote's.
        let mut answered: Vec<Pending> = Vec::new();
        let result = self.ask_until(&mut answered, cancel, still_valid, cx, &mut attempt).await;
        for pending in answered {
            let stopped = result.as_ref().is_err_and(|error| is_cancelled(error) || error.is::<CheckoutChanged>());
            let strict = pending.only_here || pending.prompt.reason.is_for_another_account();
            let warning = self.keep_accepted(pending, result.is_ok(), cx).await;
            // (whoever cancels is not told that a sign-in of the usual kind was not saved)
            if let Some(warning) = warning.filter(|_| !stopped || strict) {
                self.warnings.borrow_mut().push(warning);
            }
        }
        result
    }

    async fn ask_until<T>(
        &self,
        answered: &mut Vec<Pending>,
        cancel: &Cancel,
        still_valid: &dyn Fn(&mut AsyncApp) -> bool,
        cx: &mut AsyncApp,
        attempt: &mut impl AsyncFnMut(&mut AsyncApp) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let mut prompts = 0;
        loop {
            let error = match attempt(cx).await {
                Ok(value) => return Ok(value),
                Err(error) => error,
            };
            if is_cancelled(&error) {
                return Err(error);
            }
            if cancel.is_cancelled() {
                // A question that is not asked because Cancel was pressed: the operation ends as cancelled.
                let asks = self.engine.classify(&error).is_some();
                return Err(if asks { anyhow::Error::new(sgd_core::Cancelled) } else { error });
            }
            let Some(request) = self.engine.classify(&error) else {
                // The operation failed for another reason (a refused push, a 500, a lost connection). The person's tick
                // is honoured only if the server answered a request that carried the sign-in with a success before
                // that (a refused push is such a case); the engine says if it had not.
                return Err(error);
            };
            if prompts >= MAX_PROMPTS {
                return Err(error);
            }
            prompts += 1;
            match self.ask(&request, cx).await {
                Asked::Informed => return Err(error),
                Asked::Dismissed => {
                    // After a 404 or a 403 the person must be able to correct the address: the failure is told, and
                    // nothing counts as cancelled.
                    if let SignInRequest::Credentials(prompt) = &request
                        && let Some(failure) = &prompt.extras.failure
                        && !cancel.is_cancelled()
                    {
                        return Err(anyhow::Error::new(sgd_core::GitError {
                            message: failure.clone(),
                            exit_code: 128,
                        }));
                    }
                    cancel.cancel();
                    return Err(anyhow::Error::new(sgd_core::Cancelled));
                }
                Asked::Answer(answer) => {
                    if cancel.is_cancelled() {
                        // Cancel was pressed elsewhere (the operation's own button) while the dialog was open.
                        drop(answer);
                        return Err(anyhow::Error::new(sgd_core::Cancelled));
                    }
                    if !still_valid(cx) {
                        drop(answer);
                        cancel.cancel();
                        return Err(anyhow::Error::new(CheckoutChanged));
                    }
                    // a name and password chosen in the question about the Windows account answer the credentials question
                    let request = match (&request, &answer) {
                        (SignInRequest::WindowsAccount(account), SignInAnswer::Credentials { .. })
                            if account.password.is_some() =>
                        {
                            SignInRequest::Credentials(account.password.clone().expect("checked"))
                        }
                        _ => request.clone(),
                    };
                    if let (
                        SignInRequest::Credentials(prompt),
                        SignInAnswer::Credentials { username, save, only_here, .. },
                    ) = (&request, &answer)
                    {
                        // a new answer about the same thing takes the place of the one before, which opened nothing
                        if let Some(at) = answered.iter().position(|before| before.is_about(prompt)) {
                            let before = answered.remove(at);
                            self.keep_accepted(before, false, cx).await;
                        }
                        let kept = *save || prompt.extras.place != CredentialsPlace::Server;
                        answered.extend(kept.then(|| Pending {
                            prompt: prompt.clone(),
                            username: username.clone(),
                            save: *save,
                            only_here: *only_here,
                        }));
                    }
                    let (engine, applied_request) = (self.engine.clone(), request.clone());
                    let applied = cx
                        .background_executor()
                        .spawn(crate::threading::guarded(async move { engine.apply(&applied_request, answer) }));
                    if let Some(warning) = applied.await? {
                        self.warnings.borrow_mut().push(warning);
                    }
                    if cancel.is_cancelled() {
                        return Err(anyhow::Error::new(sgd_core::Cancelled));
                    }
                    self.remember(&request, cx);
                }
            }
        }
    }

    /// Ends a typed sign-in: saves one the server accepted, if the person asked for that. Gives what is to be said about
    /// it (a save that did not work is a notice, never a failed operation).
    async fn keep_accepted(&self, pending: Pending, operation_succeeded: bool, cx: &mut AsyncApp) -> Option<String> {
        let engine = self.engine.clone();
        let saved = cx
            .background_executor()
            .spawn(crate::threading::guarded(async move {
                engine.save_accepted(&pending.prompt, &pending.username, pending.save, operation_succeeded)
            }))
            .await;
        saved.unwrap_or_else(|error| {
            Some(format!("The sign-in could not be saved ({error}). It is kept until the app closes."))
        })
    }

    /// Keeps the decisions that outlive the session: the servers approved for the Windows account (by origin) and the
    /// certificates trusted (host, port, fingerprint).
    fn remember(&self, request: &SignInRequest, cx: &mut AsyncApp) {
        let Some(store) = &self.settings else { return };
        match request {
            SignInRequest::WindowsAccount(prompt) => {
                let origin = prompt.origin.clone();
                store.update(cx, |store, cx| store.update_in(cx, |settings| settings.approve_windows_sign_in(&origin)));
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

    /// The fingerprint of another certificate the person trusted for this server earlier (kept in the settings).
    fn trusted_before(&self, prompt: &super::request::CertificatePrompt, cx: &mut AsyncApp) -> Option<String> {
        let store = self.settings.as_ref()?;
        let port = prompt.port.unwrap_or(443);
        store.read_with(cx, |store, _| {
            store
                .current()
                .trusted_servers
                .iter()
                .find(|known| {
                    known.host.eq_ignore_ascii_case(&prompt.host)
                        && known.port == port
                        && known.fingerprint != prompt.fingerprint
                })
                .map(|known| known.fingerprint.clone())
        })
    }

    async fn ask_credentials(&self, prompt: &CredentialsPrompt, cx: &mut AsyncApp) -> Asked {
        let can_save = self.engine.can_save_credentials();
        let (dialogs, os) = (self.dialogs.clone(), self.os);
        let dialog = cx.new(|_| CredentialsDialog::new(prompt.clone(), can_save, os));
        if !show(&dialogs, &dialog, cx).await {
            return Asked::Dismissed;
        }
        let (only_here, (username, secret, save)) =
            dialog.update(cx, |dialog, _| (dialog.only_here(), dialog.take_answer()));
        Asked::Answer(SignInAnswer::Credentials { username, secret, save, only_here })
    }

    async fn ask(&self, request: &SignInRequest, cx: &mut AsyncApp) -> Asked {
        let dialogs = self.dialogs.clone();
        match request {
            SignInRequest::UnknownHostKey(prompt) => {
                let strict = prompt.strict;
                let dialog = cx.new(|_| UnknownHostDialog::new(prompt.clone()));
                if !show(&dialogs, &dialog, cx).await {
                    return Asked::Dismissed;
                }
                // With `StrictHostKeyChecking yes` there is nothing to trust: the dialog only says what to edit.
                if strict { Asked::Informed } else { Asked::Answer(SignInAnswer::TrustHostKey) }
            }
            SignInRequest::HostKeyChanged(prompt) => {
                let dialog = cx.new(|_| HostKeyChangedDialog::new(prompt.clone()));
                show(&dialogs, &dialog, cx).await;
                Asked::Informed
            }
            SignInRequest::RedirectRefused(prompt) => {
                let dialog = cx.new(|_| RedirectRefusedDialog::new(prompt.clone()));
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
            SignInRequest::SshQuestion(prompt) => {
                let dialog = cx.new(|_| SshQuestionDialog::new(prompt.clone()));
                if !show(&dialogs, &dialog, cx).await {
                    return Asked::Dismissed;
                }
                Asked::Answer(SignInAnswer::SshAnswer(dialog.update(cx, |dialog, _| dialog.take_secret())))
            }
            SignInRequest::Credentials(prompt) => self.ask_credentials(prompt, cx).await,
            SignInRequest::WindowsAccount(prompt) => {
                let dialog = cx.new(|_| WindowsAccountDialog::new(prompt.clone()));
                if !show(&dialogs, &dialog, cx).await {
                    return Asked::Dismissed;
                }
                // a name and password instead of the account (NTLM takes both): the credentials question follows
                if dialog.read_with(cx, |dialog, _| dialog.wants_password())
                    && let Some(password) = &prompt.password
                {
                    return self.ask_credentials(password, cx).await;
                }
                Asked::Answer(SignInAnswer::ApproveWindowsAccount)
            }
            SignInRequest::Certificate(prompt) => {
                let mut prompt = prompt.clone();
                prompt.replaces = self.trusted_before(&prompt, cx);
                let dialog = cx.new(|_| CertificateDialog::new(prompt));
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
