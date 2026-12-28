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
        alias: None,
        strict: false,
        token: EngineToken::none(),
    })
}

fn credentials(reason: CredentialsReason) -> SignInRequest {
    SignInRequest::Credentials(CredentialsPrompt {
        url: "https://git.example.com/team/repo.git".into(),
        host: "git.example.com".into(),
        username: Some("ada".into()),
        reason,
        saved_refused: false,
        username_locked: false,
        large_files: None,
        header_kept_back: None,
        extras: Default::default(),
    })
}

fn credentials_prompt(url: &str, username: Option<&str>, reason: CredentialsReason) -> CredentialsPrompt {
    CredentialsPrompt {
        url: url.into(),
        host: url
            .split("://")
            .nth(1)
            .and_then(|rest| rest.split('/').next())
            .and_then(|authority| authority.rsplit('@').next())
            .and_then(|host_and_port| host_and_port.split(':').next())
            .unwrap_or("")
            .into(),
        username: username.map(str::to_string),
        reason,
        saved_refused: false,
        username_locked: false,
        large_files: None,
        header_kept_back: None,
        extras: Default::default(),
    }
}

fn passphrase(rejected: bool) -> SignInRequest {
    SignInRequest::Passphrase(PassphrasePrompt { key_path: PathBuf::from("id_work"), rejected, signing: false })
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
                saved_refused: false,
                username_locked: false,
                large_files: None,
                header_kept_back: None,
                extras: Default::default(),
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
            0 => fail(SignInRequest::WindowsAccount(WindowsAccountPrompt {
                host: "tfs.example.com".into(),
                origin: "https://tfs.example.com".into(),
                password: None,
            })),
            1 => fail(SignInRequest::Certificate(CertificatePrompt {
                host: "git.example.com".into(),
                port: Some(8443),
                fingerprint: "SHA256:cert".into(),
                replaces: None,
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
        assert!(!dialog.dialog().has_secondary(), "a server that takes no password offers none");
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

/// R6 of the second recheck: an NTLM server takes a name and password as well as the Windows account, but the app only
/// ever asked about the account. The question now has a third button for a name and password, which opens the
/// credentials question; what is typed is applied (and saved, if ticked) as any sign-in.
#[gpui::test]
async fn an_ntlm_server_offers_a_name_and_password_beside_the_windows_account(cx: &mut TestAppContext) {
    let h = harness(cx, true);
    let task = h.start(
        cx,
        || true,
        |n| match n {
            0 => fail(SignInRequest::WindowsAccount(WindowsAccountPrompt {
                host: "tfs.example.com".into(),
                origin: "https://tfs.example.com".into(),
                password: Some(credentials_prompt(
                    "https://tfs.example.com/team/repo.git",
                    Some("ada"),
                    CredentialsReason::NothingStored,
                )),
            })),
            _ => Ok(3),
        },
    );
    let account = h.current(cx);
    let model = account.downcast::<WindowsAccountDialog>().unwrap();
    model.read_with(cx, |dialog, _| {
        assert_eq!(dialog.dialog().secondary_text.as_deref(), Some("Use a name and password"));
    });
    cx.update(|cx| account.accept_secondary(cx));
    let credentials = h.current(cx);
    let model = credentials.downcast::<CredentialsDialog>().unwrap();
    model.update(cx, |dialog, _| {
        dialog.set_secret(Secret::from_text(PASSWORD));
        dialog.set_save(true);
    });
    cx.update(|cx| credentials.accept(cx));
    assert_eq!(task.await.unwrap(), 3);
    let applied = h.engine.applied();
    assert_eq!(applied.iter().map(|a| a.kind).collect::<Vec<_>>(), ["credentials"], "the account was not approved");
    assert_eq!(applied[0].username.as_deref(), Some("ada"));
    assert_eq!(h.engine.saved(), [("https://tfs.example.com/team/repo.git".to_string(), "ada".to_string())]);
    // choosing the account still approves it
    let h = harness(cx, true);
    let task = h.start(
        cx,
        || true,
        |n| match n {
            0 => fail(SignInRequest::WindowsAccount(WindowsAccountPrompt {
                host: "tfs.example.com".into(),
                origin: "https://tfs.example.com".into(),
                password: Some(credentials_prompt(
                    "https://tfs.example.com/team/repo.git",
                    None,
                    CredentialsReason::NothingStored,
                )),
            })),
            _ => Ok(4),
        },
    );
    let account = h.current(cx);
    cx.update(|cx| account.accept(cx));
    assert_eq!(task.await.unwrap(), 4);
    assert_eq!(h.engine.applied().iter().map(|a| a.kind).collect::<Vec<_>>(), ["windows-account"]);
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
        // B2: the advice for a revoked key is not to connect, and never to remove the line that keeps it out
        let advice = dialog.how_to_continue();
        assert!(advice.contains("Do not connect") && advice.contains("Do not remove"), "{advice}");
        assert!(!advice.contains("remove the old line"), "{advice}");
        assert!(!dialog.consequence().contains("intercepting"), "{}", dialog.consequence());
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
                saved_refused: false,
                username_locked: false,
                large_files: None,
                header_kept_back: None,
                extras: Default::default(),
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

fn ssh_question(password: Option<(&str, &str)>, text: &str, rejected: bool) -> SshQuestionPrompt {
    SshQuestionPrompt {
        host: "git.example.com".into(),
        port: 2222,
        password: password.map(|(user, host)| (user.to_string(), host.to_string())),
        text: text.to_string(),
        rejected,
        token: EngineToken::none(),
    }
}

#[gpui::test]
async fn a_question_of_the_ssh_program_is_answered_and_the_operation_runs_again(cx: &mut TestAppContext) {
    let h = harness(cx, true);
    let task = h.start(
        cx,
        || true,
        |n| match n {
            0 | 1 => fail(SignInRequest::SshQuestion(ssh_question(None, "(git@git.example.com) Code:", n == 1))),
            _ => Ok(5),
        },
    );
    for (answer, refused) in [("111", false), ("222", true)] {
        let dialog = h.current(cx);
        let model = dialog.downcast::<SshQuestionDialog>().unwrap();
        model.update(cx, |dialog, cx| {
            assert_eq!(dialog.problem().is_some(), refused);
            assert!(!dialog.is_shown() && !dialog.can_accept(cx), "nothing is filled in or shown by itself");
            dialog.set_secret(Secret::from_text(answer));
            assert!(dialog.can_accept(cx));
        });
        cx.update(|cx| dialog.accept(cx));
    }
    assert_eq!(task.await.unwrap(), 5);
    let applied: Vec<_> = h.engine.applied().into_iter().map(|a| (a.kind, a.secret.unwrap())).collect();
    assert_eq!(applied, [("ssh-answer", "111".to_string()), ("ssh-answer", "222".to_string())]);
    assert!(h.engine.saved().is_empty());
}

#[test]
fn what_a_question_of_the_ssh_program_says() {
    let dialog = |password, text: &str| SshQuestionDialog::new(ssh_question(password, text, false));
    let words = |dialog: &SshQuestionDialog| {
        let state = dialog.dialog();
        (state.title.to_string(), state.subtitle.clone().map(|text| text.to_string()), dialog.headline())
    };
    let own = dialog(Some(("git", "git.example.com")), "git@git.example.com's password:");
    let headline = |host: &str| format!("Your SSH program asks for the password of git@{host}.");
    assert_eq!(words(&own), ("Sign in to git.example.com".into(), None, headline("git.example.com")));
    assert_eq!((own.quoted(), own.can_show()), (None, false));
    // a jump server is named as ssh names it, with the server the person asked for
    let jump = dialog(Some(("git", "jump.example.com")), "");
    let target = Some("To connect to git.example.com:2222".to_string());
    assert_eq!(words(&jump), ("Sign in to jump.example.com".into(), target, headline("jump.example.com")));
    // any other text stands apart and is named as the program's
    let mut other = dialog(None, &"line\n".repeat(100));
    let expected = ("Question from SSH".into(), Some("git.example.com:2222".into()), "Your SSH program asks:".into());
    assert_eq!(words(&other), expected);
    assert_eq!(other.quoted().unwrap().lines().count(), 13);
    assert_eq!(other.origin_note(), Some("This text comes from your SSH program or the server."));
    other.set_shown(true);
    assert!(other.is_shown());
    let signing = |signing| {
        let dialog = PassphraseDialog::new(PassphrasePrompt { key_path: "id".into(), rejected: false, signing });
        (dialog.dialog().title.to_string(), dialog.memory_note().contains("this operation only"))
    };
    assert_eq!(signing(true), ("Unlock your signing key".to_string(), true));
    assert_eq!(signing(false), ("Key passphrase".to_string(), false));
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
        SignInAnswer::Credentials {
            username: "ada".into(),
            secret: Secret::from_text(PASSWORD),
            save: true,
            only_here: false
        }
    ));
    printed.push(format!("{:?}", SignInAnswer::Passphrase(Secret::from_text(PASSWORD))));
    printed.push(format!("{:?}", SignInAnswer::SshAnswer(Secret::from_text(PASSWORD))));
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

// ---- saving, replacing and what the dialogs say (the recheck's B1-B4 and the adapter list) -----------------------------

/// Runs the credentials question once, answers it with `PASSWORD` and `save`, and ends the operation as `outcome`.
async fn sign_in_then(
    cx: &mut TestAppContext,
    h: &Harness,
    save: bool,
    outcome: impl Fn() -> anyhow::Result<u32> + 'static,
) -> anyhow::Result<u32> {
    let task = h.start(
        cx,
        || true,
        move |n| if n == 0 { fail(credentials(CredentialsReason::NothingStored)) } else { outcome() },
    );
    let dialog = h.current(cx);
    let model = dialog.downcast::<CredentialsDialog>().unwrap();
    model.update(cx, |dialog, _| {
        dialog.set_secret(Secret::from_text(PASSWORD));
        dialog.set_save(save);
    });
    cx.update(|cx| dialog.accept(cx));
    task.await
}

#[gpui::test]
async fn a_sign_in_is_saved_after_the_server_accepted_it_and_not_before(cx: &mut TestAppContext) {
    let h = harness(cx, true);
    assert_eq!(sign_in_then(cx, &h, true, || Ok(1)).await.unwrap(), 1);
    // the engine had the answer first, the save came last, once, under the address the server asked about
    assert_eq!(h.engine.events(), ["apply credentials", "save"]);
    assert_eq!(h.engine.saved(), [("https://git.example.com/team/repo.git".to_string(), "ada".to_string())]);
    assert_eq!(*h.engine.save_calls.lock().unwrap(), [true], "the operation had succeeded");
    assert!(h.flow.take_warnings().is_empty());
}

#[gpui::test]
async fn a_sign_in_the_server_refused_or_that_was_not_ticked_is_not_saved(cx: &mut TestAppContext) {
    // ticked, but the operation does not succeed with it
    let h = harness(cx, true);
    *h.engine.not_accepted.lock().unwrap() = true;
    let error = sign_in_then(cx, &h, true, || Err(anyhow::anyhow!("The remote is gone."))).await.unwrap_err();
    assert!(error.to_string().contains("gone"));
    assert!(h.engine.saved().is_empty(), "nothing is saved for a sign-in that never worked");
    // the engine was asked, said the server never accepted it, and the person is told
    assert_eq!(h.engine.events(), ["apply credentials", "save"]);
    assert_eq!(h.flow.take_warnings().len(), 1);
    // not ticked
    let h = harness(cx, true);
    sign_in_then(cx, &h, false, || Ok(1)).await.unwrap();
    assert!(h.engine.saved().is_empty());
    assert_eq!(h.engine.events(), ["apply credentials"]);
}

/// R4 (low): the Save tick was lost without a word when the operation then failed for another reason, such as a rejected
/// push, although the server had accepted the sign-in.
#[gpui::test]
async fn a_sign_in_the_server_accepted_is_saved_although_the_operation_then_failed_for_another_reason(
    cx: &mut TestAppContext,
) {
    let h = harness(cx, true);
    let error =
        sign_in_then(cx, &h, true, || Err(anyhow::anyhow!("remote: pre-receive hook declined"))).await.unwrap_err();
    assert!(error.to_string().contains("declined"));
    // the engine decides: the flow tells it the operation had failed, and it saves only a sign-in a request got a success for
    assert_eq!(*h.engine.save_calls.lock().unwrap(), [false]);
    assert_eq!(h.engine.events(), ["apply credentials", "save"]);
    assert_eq!(h.engine.saved(), [("https://git.example.com/team/repo.git".to_string(), "ada".to_string())]);
    assert!(h.flow.take_warnings().is_empty());
    // not ticked: nothing is asked of the engine
    let h = harness(cx, true);
    sign_in_then(cx, &h, false, || Err(anyhow::anyhow!("declined"))).await.unwrap_err();
    assert_eq!(h.engine.events(), ["apply credentials"]);
}

#[gpui::test]
async fn a_save_that_fails_is_a_notice_and_the_operation_still_succeeded(cx: &mut TestAppContext) {
    let h = harness(cx, true);
    *h.engine.save_error.lock().unwrap() = Some("the store is locked".into());
    assert_eq!(sign_in_then(cx, &h, true, || Ok(9)).await.unwrap(), 9, "the operation is not failed by the save");
    let warnings = h.flow.take_warnings();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("could not be saved") && warnings[0].contains("the store is locked"), "{warnings:?}");
    assert!(warnings[0].contains("until the app closes"), "{warnings:?}");
    // a store that is not there is said too, in the engine's words
    let h = harness(cx, true);
    *h.engine.save_notice.lock().unwrap() = Some("No password store is available here.".into());
    sign_in_then(cx, &h, true, || Ok(1)).await.unwrap();
    assert_eq!(h.flow.take_warnings(), ["No password store is available here."]);
}

#[gpui::test]
async fn a_refused_saved_sign_in_offers_to_replace_it_and_removes_nothing(cx: &mut TestAppContext) {
    let h = harness(cx, true);
    let task = h.start(
        cx,
        || true,
        |n| {
            if n == 0 {
                fail(SignInRequest::Credentials(CredentialsPrompt {
                    saved_refused: true,
                    ..credentials_prompt("https://git.example.com/r.git", Some("ada"), CredentialsReason::Rejected)
                }))
            } else {
                Ok(1)
            }
        },
    );
    let dialog = h.current(cx);
    let model = dialog.downcast::<CredentialsDialog>().unwrap();
    model.update(cx, |dialog, _| {
        assert!(dialog.replaces_saved());
        assert!(
            dialog.save() && dialog.save_label().starts_with("Replace the sign-in saved in"),
            "{}",
            dialog.save_label()
        );
        let message = dialog.message();
        assert!(
            message.contains("saved on this computer") && message.contains("until the server accepts"),
            "{message}"
        );
        dialog.set_secret(Secret::from_text(PASSWORD));
    });
    cx.update(|cx| dialog.accept(cx));
    task.await.unwrap();
    assert!(h.engine.forgotten().is_empty(), "nothing is removed silently");
    assert_eq!(h.engine.saved().len(), 1, "the new sign-in replaces it after the server accepted");
}

#[gpui::test]
async fn the_user_name_of_an_address_that_names_one_cannot_be_changed(cx: &mut TestAppContext) {
    let dialog = cx.new(|_| {
        CredentialsDialog::new(
            CredentialsPrompt {
                username_locked: true,
                large_files: None,
                header_kept_back: None,
                ..credentials_prompt("https://git.example.com/r.git", Some("ada"), CredentialsReason::Rejected)
            },
            true,
            OsFamily::Windows,
        )
    });
    dialog.update(cx, |dialog, _| {
        assert!(dialog.username_locked());
        dialog.set_username("someone-else");
        assert_eq!(dialog.username(), "ada");
        dialog.set_secret(Secret::from_text("t"));
        assert_eq!(dialog.take_answer().0, "ada");
    });
    // an address with no user: the person types one
    let open = cx.new(|_| {
        CredentialsDialog::new(
            credentials_prompt("https://git.example.com/r.git", None, CredentialsReason::NothingStored),
            true,
            OsFamily::Windows,
        )
    });
    open.update(cx, |dialog, _| {
        assert!(!dialog.username_locked());
        dialog.set_username("ada");
        assert_eq!(dialog.username(), "ada");
    });
}

#[gpui::test]
async fn the_sign_in_dialog_shows_the_port_and_warns_when_the_address_is_not_encrypted(cx: &mut TestAppContext) {
    let make = |url: &str| {
        let prompt = credentials_prompt(url, None, CredentialsReason::NothingStored);
        cx_new_credentials(prompt)
    };
    let plain = make("http://git.example.com:8080/team/r.git");
    assert_eq!(plain.server(), "git.example.com:8080");
    assert_eq!(plain.dialog().title.as_ref(), "Sign in to git.example.com:8080");
    assert!(plain.is_unencrypted());
    let warning = plain.unencrypted_warning().unwrap();
    assert!(warning.contains("not encrypted") && warning.contains("git.example.com:8080"), "{warning}");
    assert!(plain.message().contains("git.example.com:8080"));
    let secure = make("https://git.example.com/team/r.git");
    assert_eq!(secure.server(), "git.example.com", "the scheme's own port is not shown");
    assert!(secure.unencrypted_warning().is_none());
    let other_port = make("https://ann@git.example.com:8443/r.git");
    assert_eq!(other_port.server(), "git.example.com:8443");
    assert!(!other_port.is_unencrypted());
    // http on its own port is still unencrypted
    let http = make("http://git.example.com/r.git");
    assert_eq!(http.server(), "git.example.com");
    assert!(http.is_unencrypted());
    let _ = cx;
}

fn cx_new_credentials(prompt: CredentialsPrompt) -> CredentialsDialog {
    CredentialsDialog::new(prompt, true, OsFamily::Linux)
}

fn strict_unknown_host(alias: Option<&str>) -> UnknownHostPrompt {
    match unknown_host() {
        SignInRequest::UnknownHostKey(prompt) => UnknownHostPrompt {
            strict: true,
            alias: alias.map(str::to_string),
            known_hosts_file: PathBuf::from("/home/me/.ssh/known_hosts"),
            known_key_types: Vec::new(),
            ..prompt
        },
        _ => unreachable!(),
    }
}

#[gpui::test]
async fn with_strict_host_key_checking_there_is_no_trust_button_and_the_file_and_alias_are_named(
    cx: &mut TestAppContext,
) {
    let h = harness(cx, false);
    let task = h.start(cx, || true, |_| fail(SignInRequest::UnknownHostKey(strict_unknown_host(Some("work-git")))));
    let dialog = h.current(cx);
    let model = dialog.downcast::<UnknownHostDialog>().unwrap();
    model.read_with(cx, |dialog, _| {
        assert!(dialog.is_strict());
        assert_eq!(dialog.dialog().primary_text.as_ref(), "Close", "no Trust and continue");
        assert!(!dialog.dialog().has_cancel(), "Close only");
        let advice = dialog.advice();
        assert!(advice.contains("/home/me/.ssh/known_hosts") && advice.contains("work-git"), "{advice}");
        assert!(advice.contains("StrictHostKeyChecking"), "{advice}");
        assert!(dialog.alias_note().unwrap().contains("work-git"));
    });
    cx.update(|cx| dialog.accept(cx));
    assert!(task.await.is_err(), "the operation ends with the engine's own error");
    assert!(h.engine.applied().is_empty(), "nothing was trusted");
    assert_eq!(h.attempts.get(), 1);
    // without strict checking the alias is said too: the key goes under that name
    let normal = UnknownHostDialog::new(UnknownHostPrompt { strict: false, ..strict_unknown_host(Some("work-git")) });
    assert_eq!(normal.dialog().primary_text.as_ref(), "Trust and continue");
    assert!(normal.alias_note().unwrap().contains("saved in known_hosts as work-git"));
}

#[gpui::test]
async fn a_refused_redirect_says_where_it_was_sent_and_what_to_change(cx: &mut TestAppContext) {
    let h = harness(cx, false);
    let task = h.start(
        cx,
        || true,
        |_| {
            fail(SignInRequest::RedirectRefused(RedirectPrompt {
                from: "https://git.example.com".into(),
                to: "https://elsewhere.example.net/team/r.git".into(),
            }))
        },
    );
    let dialog = h.current(cx);
    let model = dialog.downcast::<RedirectRefusedDialog>().unwrap();
    model.read_with(cx, |dialog, _| {
        assert_eq!(dialog.dialog().title.as_ref(), "Server moved");
        assert!(!dialog.dialog().has_cancel(), "Close only");
        assert_eq!(
            (dialog.from(), dialog.to()),
            ("https://git.example.com", "https://elsewhere.example.net/team/r.git")
        );
        assert!(dialog.headline().contains("git.example.com"));
        assert!(dialog.consequence().contains("Nothing was sent"));
        assert!(dialog.what_to_change().contains("address of the remote"));
    });
    cx.update(|cx| dialog.accept(cx));
    assert!(task.await.is_err());
    assert!(h.engine.applied().is_empty());
}

#[gpui::test]
async fn an_answer_to_an_operation_that_was_cancelled_meanwhile_is_not_applied(cx: &mut TestAppContext) {
    let h = harness(cx, true);
    let task = h.start(cx, || true, |_| fail(credentials(CredentialsReason::NothingStored)));
    let dialog = h.current(cx);
    dialog
        .downcast::<CredentialsDialog>()
        .unwrap()
        .update(cx, |dialog, _| dialog.set_secret(Secret::from_text(PASSWORD)));
    // the operation's own Cancel button, while the dialog is open
    h.cancel.cancel();
    cx.update(|cx| dialog.accept(cx));
    let error = task.await.unwrap_err();
    assert!(is_cancelled(&error), "{error:#}");
    assert!(h.engine.applied().is_empty(), "the answer was dropped, not given to the engine");
    assert!(h.engine.saved().is_empty());
    assert_eq!(h.attempts.get(), 1);
}

#[gpui::test]
async fn the_windows_account_dialog_names_the_scheme_host_and_port(cx: &mut TestAppContext) {
    let dialog = cx.new(|_| {
        WindowsAccountDialog::new(WindowsAccountPrompt {
            host: "tfs.example.com".into(),
            origin: "http://tfs.example.com:8080".into(),
            password: None,
        })
    });
    dialog.read_with(cx, |dialog, _| {
        let message = dialog.message();
        assert!(
            message.contains("http://tfs.example.com:8080") && message.contains("scheme, host and port"),
            "{message}"
        );
        assert!(message.contains("not encrypted"), "{message}");
        assert!(dialog.dialog().title.contains("http://tfs.example.com:8080"));
    });
}

#[gpui::test]
async fn a_certificate_that_replaces_an_earlier_one_says_so(cx: &mut TestAppContext) {
    let prompt = |replaces: Option<&str>| CertificatePrompt {
        host: "git.example.com".into(),
        port: None,
        fingerprint: "SHA256:new".into(),
        replaces: replaces.map(str::to_string),
        token: EngineToken::none(),
    };
    let fresh = cx.new(|_| CertificateDialog::new(prompt(None)));
    fresh.read_with(cx, |dialog, _| assert!(dialog.replaces_note().is_none()));
    let changed = cx.new(|_| CertificateDialog::new(prompt(Some("SHA256:old"))));
    changed.read_with(cx, |dialog, _| {
        let note = dialog.replaces_note().unwrap();
        assert!(note.contains("SHA256:old") && note.contains("replaces it"), "{note}");
    });
}

/// The flow fills in "replaces" from the settings: the certificate trusted for that host and port before.
#[gpui::test]
async fn the_flow_tells_which_certificate_a_new_one_replaces(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("simplegit-signin-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&root);
    let settings = cx.new(|_| {
        crate::settings::SettingsStore::new(crate::settings::SettingsLocation::new(root.join("settings.json")))
    });
    settings.update(cx, |store, cx| {
        store.update_in(cx, |settings| settings.trust_server("git.example.com", 8443, "SHA256:old"))
    });
    let dialogs = cx.new(|_| DialogService::new());
    let engine = Arc::new(FakeEngine::new(false));
    let flow = Rc::new(SignInFlow::new(engine.clone(), dialogs.clone(), Some(settings.clone()), OsFamily::Windows));
    let cancel = Cancel::new();
    let task = {
        let (flow, cancel) = (flow.clone(), cancel.clone());
        cx.spawn(async move |mut cx| {
            let tries = Cell::new(0);
            flow.run(&cancel, &|_| true, &mut cx, async |_| {
                tries.set(tries.get() + 1);
                if tries.get() == 1 {
                    fail(SignInRequest::Certificate(CertificatePrompt {
                        host: "git.example.com".into(),
                        port: Some(8443),
                        fingerprint: "SHA256:new".into(),
                        replaces: None,
                        token: EngineToken::none(),
                    }))
                } else {
                    Ok(1)
                }
            })
            .await
        })
    };
    cx.run_until_parked();
    let dialog = dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).expect("a dialog");
    let model = dialog.downcast::<CertificateDialog>().unwrap();
    model.read_with(cx, |dialog, _| {
        assert!(dialog.replaces_note().unwrap().contains("SHA256:old"));
    });
    cx.update(|cx| dialog.accept(cx));
    assert_eq!(task.await.unwrap(), 1);
    // the new certificate is what the settings keep now
    settings.read_with(cx, |store, _| {
        assert_eq!(store.current().trusted_servers.len(), 1);
        assert_eq!(store.current().trusted_servers[0].fingerprint, "SHA256:new");
    });
    let _ = std::fs::remove_dir_all(&root);
}

// ---- the questions of a signing program ----

/// The engine's side: one question from a worker, which waits for the answer.
fn ask_from_a_worker(
    ask: &sgd_core::SigningQuestion,
    rejected: bool,
    cancel: &Cancel,
) -> std::thread::JoinHandle<bool> {
    let (ask, cancel) = (ask.clone(), cancel.clone());
    let prompt = PassphrasePrompt { key_path: PathBuf::from("id_sign"), rejected, signing: true };
    std::thread::spawn(move || ask(anyhow::Error::new(FakeRequest(SignInRequest::Passphrase(prompt))), &cancel))
}

fn wait_until(cx: &mut TestAppContext, what: &str, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    for _ in 0..500 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("waited for {what}");
}

/// The worker waits while the person is asked and goes on with the answer. Cancel in the dialog cancels the operation, a
/// Cancel elsewhere closes the dialog, and without a window nobody waits.
#[gpui::test]
async fn a_signing_program_is_answered_while_the_operation_waits(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let h = harness(cx, false);
    let (ask, questions) = super::signing_question::channel();
    let window = Rc::new(Cell::new(true));
    let task = {
        let (dialogs, flow, window) = (h.dialogs.clone(), h.flow.clone(), window.clone());
        cx.spawn(async move |mut cx| {
            let flow = move |_: &mut gpui::AsyncApp| window.get().then(|| flow.clone());
            super::signing_question::answer(questions, dialogs, flow, &mut cx).await;
        })
    };
    let open = |cx: &mut TestAppContext| {
        wait_until(cx, "the dialog", |cx| h.is_open(cx));
        h.current(cx)
    };
    // a wrong passphrase, then another: each is an answer, and the second dialog says that the first was wrong
    for (rejected, text) in [(false, "first"), (true, "second")] {
        let worker = ask_from_a_worker(&ask, rejected, &h.cancel);
        let dialog = open(cx);
        let model = dialog.downcast::<PassphraseDialog>().expect("the passphrase dialog");
        assert_eq!(model.read_with(cx, |dialog, _| dialog.problem().is_some()), rejected);
        assert!(!worker.is_finished());
        model.update(cx, |dialog, _| dialog.set_secret(Secret::from_text(text)));
        cx.update(|cx| dialog.accept(cx));
        wait_until(cx, "the worker", |_| worker.is_finished());
        assert!(worker.join().unwrap());
        assert_eq!(h.engine.applied().last().unwrap().secret.as_deref(), Some(text));
    }
    // Cancel in the dialog
    let worker = ask_from_a_worker(&ask, false, &h.cancel);
    let dialog = open(cx);
    cx.update(|cx| dialog.cancel(cx));
    wait_until(cx, "the worker", |_| worker.is_finished());
    assert!(!worker.join().unwrap() && h.cancel.is_cancelled());
    // Cancel in the status row
    let cancel = Cancel::new();
    let worker = ask_from_a_worker(&ask, false, &cancel);
    open(cx);
    cancel.cancel();
    wait_until(cx, "the dialog to close", |cx| !h.is_open(cx));
    wait_until(cx, "the worker", |_| worker.is_finished());
    assert!(!worker.join().unwrap());
    // the window is gone
    window.set(false);
    let worker = ask_from_a_worker(&ask, false, &Cancel::new());
    wait_until(cx, "the worker", |_| worker.is_finished());
    assert!(!worker.join().unwrap());
    task.await;
    assert!(!ask_from_a_worker(&ask, false, &Cancel::new()).join().unwrap());
    assert_eq!(h.engine.applied().len(), 2, "nothing was applied after a Cancel");
}

/// A sign-in for large files says so, and one that only the repository's `.lfsconfig` leads to starts on Cancel with
/// nothing filled in or ticked.
#[test]
fn a_sign_in_for_large_files_says_who_asks() {
    for (which, said) in [
        (LargeFilesServer::Expected, "large files (Git LFS)"),
        (LargeFilesServer::OverHttpsForSsh, "your SSH key does not count"),
        (
            LargeFilesServer::NamedByRepository,
            ".lfsconfig asks for its large files at media.example.com, which neither the remote nor your own settings name for them.",
        ),
    ] {
        let mut prompt = credentials_prompt("https://media.example.com", Some("ann"), CredentialsReason::NothingStored);
        prompt.host = "media.example.com".into();
        prompt.large_files = Some(which);
        let model = cx_new_credentials(prompt);
        let stranger = which == LargeFilesServer::NamedByRepository;
        assert!(model.message().contains(said), "{}", model.message());
        assert_eq!(model.dialog().initial_focus_cancel, stranger);
        assert_eq!(model.username(), if stranger { "" } else { "ann" });
        assert_eq!(model.save(), !stranger);
    }
}

/// Every operation's question goes through `classify`: the engine's reason for large files reaches the dialog.
#[test]
fn the_engines_reason_for_large_files_reaches_the_prompt() {
    let engine = crate::signin::adapter::engine_for(&sgd_core::Git::native(Vec::<(String, String)>::new()));
    for (from, to) in [
        (None, None),
        (Some(sgd_core::LargeFiles::Expected), Some(LargeFilesServer::Expected)),
        (Some(sgd_core::LargeFiles::OfAnSshRemote), Some(LargeFilesServer::OverHttpsForSsh)),
        (Some(sgd_core::LargeFiles::AskedByTheRepository), Some(LargeFilesServer::NamedByRepository)),
    ] {
        let need = sgd_core::NeedsSignIn {
            url: "https://media.example.com".into(),
            host: "media.example.com".into(),
            username: None,
            reason: sgd_core::SignInReason::NothingStored,
            saved_refused: false,
            username_locked: false,
            password_allowed: false,
            large_files: from,
            header_kept_back: Some("Not sent.".into()),
            place: Default::default(),
            other_accounts: Vec::new(),
            helper_not_used: None,
            failure: None,
        };
        let Some(SignInRequest::Credentials(prompt)) = engine.classify(&anyhow::Error::new(need)) else {
            panic!("no question for {from:?}");
        };
        assert_eq!((prompt.large_files, prompt.header_kept_back.as_deref()), (to, Some("Not sent.")));
    }
}

/// The engine names a server with its port; the dialog says the port once.
#[test]
fn a_port_is_named_once_whether_the_host_has_it_or_not() {
    for (url, host, said) in [
        ("https://git.example.com:8443/r.git", "git.example.com:8443", "git.example.com:8443"),
        ("https://git.example.com:8443/r.git", "git.example.com", "git.example.com:8443"),
        ("http://127.0.0.1:18412/r.git", "127.0.0.1:18412", "127.0.0.1:18412"),
        ("https://[::1]:8443/r.git", "[::1]:8443", "[::1]:8443"),
        ("https://git.example.com/r.git", "git.example.com", "git.example.com"),
    ] {
        let mut prompt = credentials_prompt(url, None, CredentialsReason::NothingStored);
        prompt.host = host.into();
        assert_eq!(cx_new_credentials(prompt).server(), said, "{url} {host}");
    }
}

/// The remote's address is what to change only where the sign-in is for the remote itself.
#[test]
fn the_http_warning_of_large_files_does_not_speak_of_the_remotes_address() {
    let mut prompt = credentials_prompt("http://media.example.com", None, CredentialsReason::NothingStored);
    let warning = |prompt: &CredentialsPrompt| cx_new_credentials(prompt.clone()).unencrypted_warning().unwrap();
    assert!(warning(&prompt).contains("change the remote's address"));
    for which in [LargeFilesServer::Expected, LargeFilesServer::OverHttpsForSsh, LargeFilesServer::NamedByRepository] {
        prompt.large_files = Some(which);
        let said = warning(&prompt);
        assert!(said.ends_with("Sign in only if you trust the network."), "{said}");
    }
}

fn for_another_account(reason: CredentialsReason, locked: bool) -> CredentialsPrompt {
    let mut prompt = credentials_prompt("https://git.example.com/team/repo.git", Some("ann"), reason);
    prompt.username_locked = locked;
    prompt.saved_refused = true;
    prompt.extras.in_a_clone = true;
    prompt.extras.place = CredentialsPlace::Choice { repository: prompt.url.clone(), fixed: false, offered: true };
    prompt.extras.failure = Some("fatal: unable to access 'https://git.example.com/team/repo.git': not there".into());
    prompt
}

#[test]
fn what_is_asked_after_a_404_or_a_403() {
    let dialog = cx_new_credentials(for_another_account(CredentialsReason::NotShown, false));
    assert_eq!(
        dialog.message(),
        "git.example.com says that there is no repository at this address, or that ann may not see it. Check the \
         address. To use another account, sign in here."
    );
    assert!(dialog.is_refusal());
    assert_eq!(dialog.username(), "", "the name that was sent does not open it");
    assert_eq!(dialog.notes(), Vec::<String>::new());
    let dialog = cx_new_credentials(for_another_account(CredentialsReason::NotAllowed, false));
    assert_eq!(
        dialog.message(),
        "git.example.com does not let ann read this repository. To use another account, or a token with more rights, \
         sign in here."
    );
    for reason in [CredentialsReason::NotShown, CredentialsReason::NotAllowed] {
        let dialog = cx_new_credentials(for_another_account(reason, true));
        assert!(dialog.message().ends_with(
            "To use another token of ann, enter it here. For another account, change the name in the address."
        ));
        assert_eq!(dialog.username(), "ann");
        assert!(dialog.username_locked());
    }
    let mut prompt = for_another_account(CredentialsReason::NotShown, false);
    prompt.extras.other_accounts = ["bob@corp.example", "cid", "dee", "eve", "fay"].map(String::from).to_vec();
    assert_eq!(
        cx_new_credentials(prompt).notes(),
        ["Also saved for git.example.com: bob@corp.example, cid, dee and 2 more. To use one of them, put its name in \
          the address: https://bob%40corp.example@git.example.com/…"]
    );
}

#[test]
fn the_first_question_of_a_clone_says_more_and_another_one_does_not() {
    let mut prompt = credentials_prompt("https://git.example.com/r.git", None, CredentialsReason::NothingStored);
    prompt.extras.helper_note = Some("Your Git settings name a credential helper.".into());
    assert_eq!(cx_new_credentials(prompt.clone()).notes(), Vec::<String>::new(), "not a clone");
    prompt.extras.in_a_clone = true;
    assert_eq!(
        cx_new_credentials(prompt.clone()).notes(),
        [
            "Some servers ask this too when there is no repository at the address.",
            "Your Git settings name a credential helper."
        ]
    );
    prompt.reason = CredentialsReason::Rejected;
    assert_eq!(cx_new_credentials(prompt).notes(), Vec::<String>::new());
}

#[test]
fn another_account_that_is_saved_is_said_while_the_name_is_typed() {
    let mut prompt = credentials_prompt("https://git.example.com/r.git", None, CredentialsReason::NothingStored);
    prompt.extras.in_a_clone = true;
    prompt.extras.other_accounts = vec!["ann".into()];
    let mut dialog = cx_new_credentials(prompt);
    assert_eq!(dialog.account_note(), None, "no name typed");
    dialog.set_username("bob");
    assert_eq!(
        dialog.account_note().as_deref(),
        Some("The sign-in of ann stays saved. This repository will use the account you enter.")
    );
    assert_eq!(dialog.save_label(), "Save in the desktop's password store");
    dialog.set_username("ann");
    assert_eq!(dialog.account_note(), None);
    assert_eq!(dialog.save_label(), "Replace the sign-in of ann saved in the desktop's password store");
    // after a 404 the one that was sent is saved too
    let mut dialog = cx_new_credentials(for_another_account(CredentialsReason::NotShown, false));
    dialog.set_username("bob");
    assert!(dialog.account_note().is_some_and(|note| note.starts_with("The sign-in of ann stays saved.")));
    let dialog = cx_new_credentials(for_another_account(CredentialsReason::NotShown, true));
    assert_eq!(dialog.account_note(), None, "the address names the account");
}

#[gpui::test]
async fn cancel_after_a_404_tells_the_failure_and_cancels_nothing(cx: &mut TestAppContext) {
    let h = harness(cx, true);
    let prompt = for_another_account(CredentialsReason::NotShown, false);
    let failure = prompt.extras.failure.clone().unwrap();
    let task = h.start(cx, || true, move |_| fail(SignInRequest::Credentials(prompt.clone())));
    let dialog = h.current(cx);
    cx.update(|cx| dialog.cancel(cx));
    let error = task.await.unwrap_err();
    assert_eq!(error.to_string(), failure);
    assert!(!is_cancelled(&error) && !h.cancel.is_cancelled());
}

#[gpui::test]
async fn what_was_typed_is_ended_however_the_operation_ends(cx: &mut TestAppContext) {
    let h = harness(cx, true);
    let prompt = for_another_account(CredentialsReason::NotShown, false);
    let task = h.start(cx, || true, move |_| fail(SignInRequest::Credentials(prompt.clone())));
    for name in ["bob", "cid"] {
        let dialog = h.current(cx);
        let model = dialog.downcast::<CredentialsDialog>().unwrap();
        model.update(cx, |dialog, _| {
            dialog.set_username(name);
            dialog.set_secret(Secret::from_text(PASSWORD));
        });
        cx.update(|cx| dialog.accept(cx));
    }
    let dialog = h.current(cx);
    cx.update(|cx| dialog.cancel(cx));
    assert!(task.await.is_err());
    // the answer that the next one took the place of, then the last one: both with "did not succeed"
    assert_eq!(h.engine.save_calls.lock().unwrap().clone(), [false, false]);
}

#[test]
fn the_box_for_this_repository_only() {
    let mut prompt = credentials_prompt("https://git.example.com/team/r.git", None, CredentialsReason::NothingStored);
    prompt.extras.in_a_clone = true;
    prompt.extras.other_accounts = vec!["ann".into()];
    let choice = |fixed, offered| CredentialsPlace::Choice { repository: prompt.url.clone(), fixed, offered };
    let mut offered = prompt.clone();
    offered.extras.place = choice(false, true);
    let mut dialog = cx_new_credentials(offered);
    assert!(dialog.offers_only_here() && !dialog.only_here(), "off at first");
    assert_eq!(dialog.only_here_hint(), "Other repositories on git.example.com use it too.");
    dialog.set_username("ann");
    dialog.set_only_here(true);
    assert_eq!(
        dialog.only_here_hint(),
        "Other repositories on git.example.com go on without it. Its submodules and large files on git.example.com use it."
    );
    assert_eq!(dialog.save_label(), "Save in the desktop's password store", "the server's sign-in of ann stays");
    dialog.set_save(false);
    assert!(!dialog.offers_only_here() && !dialog.only_here(), "shown only while the sign-in is saved");

    let mut fixed = prompt.clone();
    fixed.extras.place = choice(true, true);
    let mut dialog = cx_new_credentials(fixed);
    assert!(dialog.only_here() && dialog.only_here_fixed());
    dialog.set_only_here(false);
    assert!(dialog.only_here());

    let mut away = prompt.clone();
    away.extras.place = choice(false, false);
    assert!(!cx_new_credentials(away).offers_only_here());
    assert!(!cx_new_credentials(prompt.clone()).offers_only_here(), "not a clone's choice");

    let mut kept = prompt.clone();
    kept.extras.place = CredentialsPlace::Repository { repository: kept.url.clone() };
    let dialog = cx_new_credentials(kept.clone());
    assert!(!dialog.offers_only_here());
    assert_eq!(dialog.save_label(), "Save in the desktop's password store for this repository");
    kept.reason = CredentialsReason::Rejected;
    kept.saved_refused = true;
    assert_eq!(
        cx_new_credentials(kept).save_label(),
        "Replace the sign-in saved in the desktop's password store for this repository"
    );
}

/// Where the Git settings switch saved sign-ins off there is no box to save it: the dialog says why, and how long the sign-in
/// is kept.
#[test]
fn a_sign_in_that_the_settings_keep_out_of_the_store_has_no_box() {
    let mut prompt = credentials_prompt("https://git.example.com/r.git", Some("ann"), CredentialsReason::Rejected);
    prompt.extras.place = CredentialsPlace::NotSaved { repository: prompt.url.clone() };
    let mut dialog = cx_new_credentials(prompt.clone());
    let said = "Your Git settings switch saved sign-ins off for this address (an empty credential.helper). Your sign-in is kept for this repository until the app closes.";
    assert_eq!(dialog.not_saved_note(), Some(said));
    assert!(!dialog.can_save() && !dialog.save() && !dialog.offers_only_here());
    dialog.set_save(true);
    dialog.set_only_here(true);
    assert!(!dialog.save() && !dialog.only_here(), "nothing turns it on");
    // (the other places, with a store and without one)
    prompt.extras.place = CredentialsPlace::Server;
    assert_eq!(cx_new_credentials(prompt.clone()).not_saved_note(), None);
    let without = CredentialsDialog::new(prompt, false, OsFamily::Linux);
    assert_eq!(without.not_saved_note(), Some("Your sign-in is kept until the app closes."));
}

/// "Replace" is said only where the saved sign-in is written over: not for another account, and not for this repository only.
#[test]
fn the_save_box_says_replace_only_where_it_does() {
    let mut prompt = credentials_prompt("https://git.example.com/r.git", Some("ann"), CredentialsReason::Rejected);
    prompt.saved_refused = true;
    prompt.extras.in_a_clone = true;
    prompt.extras.other_accounts = vec!["ann".into()];
    prompt.extras.place = CredentialsPlace::Choice { repository: prompt.url.clone(), fixed: false, offered: true };
    let mut dialog = cx_new_credentials(prompt.clone());
    assert_eq!(dialog.save_label(), "Replace the sign-in of ann saved in the desktop's password store");
    dialog.set_only_here(true);
    assert_eq!(dialog.save_label(), "Save in the desktop's password store");
    dialog.set_only_here(false);
    dialog.set_username("bob");
    assert_eq!(dialog.save_label(), "Save in the desktop's password store", "ann's stays");
    // (the address names the account)
    prompt.username_locked = true;
    prompt.extras.other_accounts.clear();
    let mut dialog = cx_new_credentials(prompt);
    assert_eq!(dialog.save_label(), "Replace the sign-in saved in the desktop's password store");
    dialog.set_only_here(true);
    assert_eq!(dialog.save_label(), "Save in the desktop's password store");
}

/// Where the address can't name the account and the sign-in is not saved for this repository, nothing keeps the repository to
/// it: the dialog doesn't promise that.
#[test]
fn an_account_that_nothing_will_remember_is_not_promised() {
    let mut prompt = credentials_prompt("https://git.example.com/r.git", None, CredentialsReason::NothingStored);
    prompt.extras.in_a_clone = true;
    prompt.extras.other_accounts = vec!["ann".into()];
    prompt.extras.place = CredentialsPlace::Choice { repository: prompt.url.clone(), fixed: true, offered: true };
    let mut dialog = cx_new_credentials(prompt);
    dialog.set_username("bob");
    let promised = "The sign-in of ann stays saved. This repository will use the account you enter.";
    assert_eq!(dialog.account_note().as_deref(), Some(promised));
    dialog.set_save(false);
    assert_eq!(dialog.account_note().as_deref(), Some("The sign-in of ann stays saved."));
}

/// One operation can ask about two servers, such as the remote's and that of its large files: each answer is kept and ended
/// with the operation.
#[gpui::test]
async fn answers_for_two_servers_are_both_saved(cx: &mut TestAppContext) {
    let h = harness(cx, true);
    let mut first = credentials_prompt("https://git.example.com/r.git", None, CredentialsReason::NothingStored);
    first.extras.place = CredentialsPlace::Choice { repository: first.url.clone(), fixed: false, offered: true };
    let second = credentials_prompt("https://files.example.org/r.git", None, CredentialsReason::NothingStored);
    let asked = std::rc::Rc::new(std::cell::Cell::new(0));
    let task = h.start(cx, || true, {
        let (first, second, asked) = (first.clone(), second.clone(), asked.clone());
        move |_| {
            asked.set(asked.get() + 1);
            match asked.get() {
                1 => fail(SignInRequest::Credentials(first.clone())),
                2 => fail(SignInRequest::Credentials(second.clone())),
                _ => Ok(1),
            }
        }
    });
    for name in ["ann", "bob"] {
        let dialog = h.current(cx);
        let model = dialog.downcast::<CredentialsDialog>().unwrap();
        model.update(cx, |dialog, _| {
            dialog.set_username(name);
            dialog.set_secret(Secret::from_text(PASSWORD));
        });
        cx.update(|cx| dialog.accept(cx));
    }
    assert_eq!(task.await.unwrap(), 1);
    assert_eq!(h.engine.save_calls.lock().unwrap().clone(), [true, true]);
    assert_eq!(h.engine.saved(), [(first.url, "ann".to_string()), (second.url, "bob".to_string())]);
}
