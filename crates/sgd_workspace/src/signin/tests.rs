//! The sign-in flow against `FakeEngine`: each error, Cancel, a second refusal, another checkout opened meanwhile, and
//! no secret in anything a log could print. No network, no credential store, no known_hosts, nothing on the screen.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{AppContext as _, Entity, Task, TestAppContext};
use sgd_core::{Cancel, is_cancelled};

use super::dialogs::*;
use super::engine::{FakeEngine, FakeRequest};
use super::flow::{CheckoutChanged, MAX_PROMPTS, SignInFlow};
use super::request::*;
use crate::dialogs::{AnyDialog, DialogModel as _, DialogService};
use crate::platform::OsFamily;
use crate::secret::Secret;

const PASSWORD: &str = "pw-7f3a9c-do-not-print";

struct Harness {
    dialogs: Entity<DialogService>,
    engine: Arc<FakeEngine>,
    flow: Rc<SignInFlow>,
    cancel: Cancel,
    attempts: Rc<Cell<usize>>,
}

fn harness(cx: &mut TestAppContext, can_save: bool) -> Harness {
    let dialogs = cx.new(|_| DialogService::new());
    let engine = Arc::new(FakeEngine::new(can_save));
    let flow = Rc::new(SignInFlow::new(engine.clone(), dialogs.clone(), None, OsFamily::Windows));
    Harness { dialogs, engine, flow, cancel: Cancel::new(), attempts: Rc::default() }
}

fn unknown_host() -> SignInRequest {
    SignInRequest::UnknownHostKey(UnknownHostPrompt {
        host: "git.example.com".into(),
        port: 22,
        key_type: "ssh-ed25519".into(),
        fingerprint: "SHA256:abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG".into(),
        known_key_types: vec!["ssh-rsa".into()],
        known_hosts_file: PathBuf::from("known_hosts"),
        token: EngineToken::none(),
    })
}

fn credentials(reason: CredentialsReason) -> SignInRequest {
    SignInRequest::Credentials(CredentialsPrompt {
        url: "https://git.example.com/team/repo.git".into(),
        host: "git.example.com".into(),
        username: Some("ada".into()),
        reason,
    })
}

fn passphrase(rejected: bool) -> SignInRequest {
    SignInRequest::Passphrase(PassphrasePrompt { key_path: PathBuf::from("id_work"), rejected })
}

fn fail(request: SignInRequest) -> anyhow::Result<u32> {
    Err(anyhow::Error::new(FakeRequest(request)))
}

impl Harness {
    /// Starts the flow with `script(n)` as the n-th attempt's outcome.
    fn start(
        &self,
        cx: &mut TestAppContext,
        still_valid: impl Fn() -> bool + 'static,
        script: impl Fn(usize) -> anyhow::Result<u32> + 'static,
    ) -> Task<anyhow::Result<u32>> {
        let (flow, cancel, attempts) = (self.flow.clone(), self.cancel.clone(), self.attempts.clone());
        cx.spawn(async move |mut cx| {
            flow.run(&cancel, &|_| still_valid(), &mut cx, async |_| {
                attempts.set(attempts.get() + 1);
                script(attempts.get() - 1)
            })
            .await
        })
    }

    fn current(&self, cx: &mut TestAppContext) -> AnyDialog {
        cx.run_until_parked();
        self.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).expect("a dialog is open")
    }

    fn is_open(&self, cx: &mut TestAppContext) -> bool {
        cx.run_until_parked();
        self.dialogs.read_with(cx, |dialogs, _| dialogs.is_open())
    }
}

#[gpui::test]
async fn an_unknown_host_asks_trusts_and_runs_again(cx: &mut TestAppContext) {
    let h = harness(cx, false);
    let task = h.start(cx, || true, |n| if n == 0 { fail(unknown_host()) } else { Ok(7) });
    let dialog = h.current(cx);
    let model = dialog.downcast::<UnknownHostDialog>().expect("the unknown host dialog");
    model.read_with(cx, |dialog, _| {
        assert!(dialog.dialog().initial_focus_cancel, "Cancel has the initial focus");
        assert_eq!(dialog.dialog().default_button(), crate::dialogs::DialogDefault::Cancel);
        assert_eq!(dialog.fingerprint(), "SHA256:abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG");
        let headline = dialog.headline();
        assert!(headline.contains("an ssh-rsa key") && headline.contains("another type"), "{headline}");
        assert!(!headline.contains("not been seen"), "{headline}");
        assert_eq!(dialog.dialog().width, 560.0, "as wide as the changed-key dialog: the fingerprint stays on a line");
        assert_eq!(dialog.dialog().primary_text.as_ref(), "Trust and continue");
    });
    cx.update(|cx| dialog.accept(cx));
    assert_eq!(task.await.unwrap(), 7);
    assert_eq!(h.attempts.get(), 2);
    let applied = h.engine.applied();
    assert_eq!(applied.len(), 1);
    assert_eq!((applied[0].kind, applied[0].host.as_deref()), ("host-key", Some("git.example.com")));
}

#[gpui::test]
async fn cancel_ends_the_operation_as_cancelled_and_gives_the_engine_nothing(cx: &mut TestAppContext) {
    let h = harness(cx, false);
    let task = h.start(cx, || true, |_| fail(unknown_host()));
    let dialog = h.current(cx);
    cx.update(|cx| dialog.cancel(cx));
    let error = task.await.unwrap_err();
    assert!(is_cancelled(&error));
    assert!(h.cancel.is_cancelled(), "the operation's token is cancelled, so it ends as Cancelled");
    assert_eq!(h.attempts.get(), 1, "no second attempt");
    assert!(h.engine.applied().is_empty());
    assert!(!h.is_open(cx));
}

#[gpui::test]
async fn a_second_refusal_of_a_passphrase_shows_the_dialog_again_with_the_reason(cx: &mut TestAppContext) {
    let h = harness(cx, false);
    let task = h.start(
        cx,
        || true,
        |n| match n {
            0 => fail(passphrase(false)),
            1 => fail(passphrase(true)),
            _ => Ok(3),
        },
    );
    let first = h.current(cx);
    let first_model = first.downcast::<PassphraseDialog>().unwrap();
    first_model.read_with(cx, |dialog, _| {
        assert_eq!(dialog.problem(), None, "no complaint the first time");
        assert!(dialog.memory_note().contains("until the app closes"));
    });
    first_model.update(cx, |dialog, _| dialog.set_secret(Secret::from_text("wrong")));
    cx.update(|cx| first.accept(cx));
    let second = h.current(cx);
    let second_model = second.downcast::<PassphraseDialog>().unwrap();
    assert_ne!(first.entity_id(), second.entity_id(), "a new dialog");
    second_model.read_with(cx, |dialog, _| assert!(dialog.problem().unwrap().contains("did not open the key")));
    second_model.update(cx, |dialog, _| dialog.set_secret(Secret::from_text("right")));
    cx.update(|cx| second.accept(cx));
    assert_eq!(task.await.unwrap(), 3);
    assert_eq!(h.attempts.get(), 3, "one attempt per answer, none on its own");
    let secrets: Vec<_> = h.engine.applied().into_iter().map(|a| a.secret.unwrap()).collect();
    assert_eq!(secrets, ["wrong", "right"]);
}

#[gpui::test]
async fn a_refused_sign_in_asks_again_and_never_retries_by_itself(cx: &mut TestAppContext) {
    let h = harness(cx, true);
    let task = h.start(
        cx,
        || true,
        |n| match n {
            0 => fail(credentials(CredentialsReason::NothingStored)),
            1 => fail(credentials(CredentialsReason::Rejected)),
            _ => Ok(1),
        },
    );
    let first = h.current(cx);
    let model = first.downcast::<CredentialsDialog>().unwrap();
    model.update(cx, |dialog, _| {
        assert!(dialog.can_save() && dialog.save(), "the box is there and on by default when the engine can save");
        assert_eq!(dialog.username(), "ada", "the known user name is filled in");
        assert!(!dialog.is_refusal());
        dialog.set_secret(Secret::from_text(PASSWORD));
    });
    cx.update(|cx| first.accept(cx));
    // The engine got the answer; the app does not send anything again until the dialog is answered.
    let second = h.current(cx);
    let model = second.downcast::<CredentialsDialog>().unwrap();
    model.read_with(cx, |dialog, _| {
        assert!(dialog.is_refusal());
        assert!(dialog.message().contains("did not accept"));
    });
    assert_eq!(h.attempts.get(), 2, "the refused sign-in was tried once");
    model.update(cx, |dialog, _| dialog.set_secret(Secret::from_text("second")));
    cx.update(|cx| second.accept(cx));
    assert_eq!(task.await.unwrap(), 1);
    let applied = h.engine.applied();
    assert_eq!(applied.len(), 2);
    assert_eq!(applied[0].username.as_deref(), Some("ada"));
    assert!(applied[0].save);
}

#[gpui::test]
async fn the_save_box_is_offered_only_when_the_engine_can_save(cx: &mut TestAppContext) {
    let dialog = cx.new(|_| {
        CredentialsDialog::new(
            match credentials(CredentialsReason::NothingStored) {
                SignInRequest::Credentials(prompt) => prompt,
                _ => unreachable!(),
            },
            false,
            OsFamily::Linux,
        )
    });
    dialog.update(cx, |dialog, _| {
        assert!(!dialog.can_save());
        dialog.set_save(true);
        assert!(!dialog.save());
        assert_eq!(dialog.save_label(), "Save in the desktop's password store");
    });
    for (os, label) in [(OsFamily::Windows, "Windows Credential Manager"), (OsFamily::MacOs, "the macOS Keychain")] {
        let dialog = CredentialsDialog::new(
            CredentialsPrompt {
                url: "https://x".into(),
                host: "github.com".into(),
                username: None,
                reason: CredentialsReason::NothingStored,
            },
            true,
            os,
        );
        assert_eq!(dialog.save_label(), format!("Save in {label}"));
        assert!(dialog.is_github() && dialog.github_note().unwrap().contains("personal access token"));
    }
}

#[gpui::test]
async fn the_windows_account_and_a_certificate_are_asked_once_and_applied(cx: &mut TestAppContext) {
    let h = harness(cx, false);
    let task = h.start(
        cx,
        || true,
        |n| match n {
            0 => fail(SignInRequest::WindowsAccount(WindowsAccountPrompt { host: "tfs.example.com".into() })),
            1 => fail(SignInRequest::Certificate(CertificatePrompt {
                host: "git.example.com".into(),
                port: Some(8443),
                fingerprint: "SHA256:cert".into(),
                token: EngineToken::none(),
            })),
            _ => Ok(5),
        },
    );
    let account = h.current(cx);
    let model = account.downcast::<WindowsAccountDialog>().unwrap();
    model.read_with(cx, |dialog, _| {
        assert_eq!(dialog.dialog().title.as_ref(), "Sign in to tfs.example.com with your Windows account?");
        assert!(dialog.dialog().initial_focus_cancel, "Cancel has the initial focus");
    });
    cx.update(|cx| account.accept(cx));
    let certificate = h.current(cx);
    let model = certificate.downcast::<CertificateDialog>().unwrap();
    model.read_with(cx, |dialog, _| {
        assert!(dialog.dialog().initial_focus_cancel);
        assert_eq!(dialog.server(), "git.example.com:8443");
        assert_eq!(dialog.dialog().primary_text.as_ref(), "Trust for this server");
    });
    cx.update(|cx| certificate.accept(cx));
    assert_eq!(task.await.unwrap(), 5);
    let kinds: Vec<_> = h.engine.applied().iter().map(|a| a.kind).collect();
    assert_eq!(kinds, ["windows-account", "certificate"]);
}

#[gpui::test]
async fn a_changed_host_key_has_no_way_on(cx: &mut TestAppContext) {
    let h = harness(cx, false);
    let original = h.start(
        cx,
        || true,
        |_| {
            fail(SignInRequest::HostKeyChanged(HostKeyChangedPrompt {
                host: "git.example.com".into(),
                port: 2222,
                key_type: "ssh-ed25519".into(),
                fingerprint: "SHA256:new".into(),
                known_fingerprints: vec!["SHA256:old".into()],
                revoked: false,
                known_hosts_file: Some(PathBuf::from("known_hosts")),
            }))
        },
    );
    let dialog = h.current(cx);
    let model = dialog.downcast::<HostKeyChangedDialog>().unwrap();
    model.read_with(cx, |dialog, _| {
        assert!(!dialog.dialog().has_cancel(), "Close only: no way to continue");
        assert_eq!(dialog.saved(), ["SHA256:old"]);
        assert_eq!(dialog.now(), "SHA256:new");
        assert!(dialog.how_to_continue().contains("known_hosts"));
        assert_eq!(dialog.dialog().title.as_ref(), "Server key changed");
    });
    cx.update(|cx| dialog.accept(cx));
    let error = original.await.unwrap_err();
    assert!(error.to_string().contains("needs an answer"), "the operation fails with the engine's own error");
    assert_eq!(h.attempts.get(), 1);
    assert!(h.engine.applied().is_empty());
}

#[gpui::test]
async fn a_revoked_key_says_revoked(cx: &mut TestAppContext) {
    let dialog = cx.new(|_| {
        HostKeyChangedDialog::new(HostKeyChangedPrompt {
            host: "h.example.com".into(),
            port: 22,
            key_type: "ssh-rsa".into(),
            fingerprint: "SHA256:x".into(),
            known_fingerprints: Vec::new(),
            revoked: true,
            known_hosts_file: None,
        })
    });
    dialog.read_with(cx, |dialog, _| {
        assert_eq!(dialog.dialog().title.as_ref(), "Server key revoked");
        assert!(dialog.headline().contains("revoked"));
    });
}

#[gpui::test]
async fn another_checkout_opened_meanwhile_stops_the_operation_without_using_the_answer(cx: &mut TestAppContext) {
    let h = harness(cx, false);
    let same = Rc::new(Cell::new(true));
    let gate = same.clone();
    let task = h.start(cx, move || gate.get(), |_| fail(passphrase(false)));
    let dialog = h.current(cx);
    dialog.downcast::<PassphraseDialog>().unwrap().update(cx, |dialog, _| dialog.set_secret(Secret::from_text("pw")));
    same.set(false);
    cx.update(|cx| dialog.accept(cx));
    let error = task.await.unwrap_err();
    assert!(error.downcast_ref::<CheckoutChanged>().is_some());
    assert!(h.cancel.is_cancelled());
    assert_eq!(h.attempts.get(), 1);
    assert!(h.engine.applied().is_empty(), "the answer was dropped, not given to the engine");
}

#[gpui::test]
async fn other_failures_pass_through_without_a_dialog(cx: &mut TestAppContext) {
    let h = harness(cx, false);
    let task = h.start(cx, || true, |_| Err(anyhow::anyhow!("The setting http.sslVerify is not supported.")));
    let error = task.await.unwrap_err();
    assert!(error.to_string().contains("http.sslVerify"));
    assert!(!h.is_open(cx));
    assert_eq!(h.attempts.get(), 1);
}

#[gpui::test]
async fn a_loop_of_questions_ends_after_the_limit(cx: &mut TestAppContext) {
    let h = harness(cx, false);
    let task = h.start(cx, || true, |_| fail(unknown_host()));
    for _ in 0..MAX_PROMPTS {
        let dialog = h.current(cx);
        cx.update(|cx| dialog.accept(cx));
    }
    assert!(task.await.is_err());
    assert_eq!(h.attempts.get(), MAX_PROMPTS + 1);
}

#[gpui::test]
async fn a_dialog_opens_over_one_that_is_open(cx: &mut TestAppContext) {
    let h = harness(cx, false);
    let under = cx.new(|_| {
        UnknownHostDialog::new(match unknown_host() {
            SignInRequest::UnknownHostKey(prompt) => prompt,
            _ => unreachable!(),
        })
    });
    h.dialogs.update(cx, |dialogs, cx| dialogs.show(under.clone(), cx));
    let task = h.start(cx, || true, |n| if n == 0 { fail(passphrase(false)) } else { Ok(2) });
    let top = h.current(cx);
    assert!(
        top.downcast::<PassphraseDialog>().is_some(),
        "the question is on top of the open dialog, not queued behind it"
    );
    top.downcast::<PassphraseDialog>().unwrap().update(cx, |dialog, _| dialog.set_secret(Secret::from_text("k")));
    cx.update(|cx| top.accept(cx));
    assert_eq!(task.await.unwrap(), 2);
}

#[gpui::test]
async fn a_warning_from_the_engine_is_kept_for_a_notice(cx: &mut TestAppContext) {
    let h = harness(cx, true);
    *h.engine.warning.lock().unwrap() = Some("Could not save the sign-in.".into());
    let task =
        h.start(cx, || true, |n| if n == 0 { fail(credentials(CredentialsReason::NothingStored)) } else { Ok(1) });
    let dialog = h.current(cx);
    dialog
        .downcast::<CredentialsDialog>()
        .unwrap()
        .update(cx, |dialog, _| dialog.set_secret(Secret::from_text(PASSWORD)));
    cx.update(|cx| dialog.accept(cx));
    task.await.unwrap();
    assert_eq!(h.flow.take_warnings(), ["Could not save the sign-in."]);
    assert!(h.flow.take_warnings().is_empty());
}

#[gpui::test]
async fn an_accept_needs_the_fields_a_sign_in_needs(cx: &mut TestAppContext) {
    let model = cx.new(|_| {
        CredentialsDialog::new(
            CredentialsPrompt {
                url: "https://x".into(),
                host: "x.example.com".into(),
                username: None,
                reason: CredentialsReason::NothingStored,
            },
            false,
            OsFamily::Windows,
        )
    });
    let can = |cx: &mut TestAppContext| cx.update(|cx| model.read(cx).can_accept(cx));
    assert!(!can(cx));
    model.update(cx, |dialog, _| dialog.set_username("ada"));
    assert!(!can(cx), "a user name is not enough");
    model.update(cx, |dialog, _| dialog.set_secret(Secret::from_text("t")));
    assert!(can(cx));
    model.update(cx, |dialog, _| dialog.set_username("  "));
    assert!(!can(cx));
}

#[gpui::test]
async fn cancelling_a_dialog_overwrites_its_secret(cx: &mut TestAppContext) {
    let h = harness(cx, false);
    let task = h.start(cx, || true, |_| fail(passphrase(false)));
    let dialog = h.current(cx);
    let model = dialog.downcast::<PassphraseDialog>().unwrap();
    model.update(cx, |dialog, _| dialog.set_secret(Secret::from_text(PASSWORD)));
    cx.update(|cx| dialog.cancel(cx));
    let _ = task.await;
    assert!(model.update(cx, |dialog, _| dialog.take_secret()).is_empty());
}

/// Nothing a log, a trace, an error or a `{:?}` can print holds the secret.
#[gpui::test]
async fn no_secret_in_anything_that_can_be_printed(cx: &mut TestAppContext) {
    let h = harness(cx, true);
    let task =
        h.start(cx, || true, |n| if n == 0 { fail(credentials(CredentialsReason::NothingStored)) } else { Ok(1) });
    let dialog = h.current(cx);
    let model = dialog.downcast::<CredentialsDialog>().unwrap();
    model.update(cx, |dialog, _| dialog.set_secret(Secret::from_text(PASSWORD)));
    let (title, message, save_label) =
        model.read_with(cx, |d, _| (d.dialog().title.to_string(), d.message(), d.save_label()));
    let mut printed = vec![title, message, save_label];
    printed.push(format!(
        "{:?}",
        SignInAnswer::Credentials { username: "ada".into(), secret: Secret::from_text(PASSWORD), save: true }
    ));
    printed.push(format!("{:?}", SignInAnswer::Passphrase(Secret::from_text(PASSWORD))));
    printed.push(format!("{:?}", Secret::from_text(PASSWORD)));
    printed.push(format!("{:?}", credentials(CredentialsReason::Rejected)));
    cx.update(|cx| dialog.accept(cx));
    task.await.unwrap();
    for line in printed {
        assert!(!line.contains(PASSWORD), "printed: {line}");
    }
    let settings = crate::settings::AppSettings::default();
    assert!(!serde_json::to_string(&settings).unwrap().contains(PASSWORD));
    let _ = RefCell::new(0);
}
