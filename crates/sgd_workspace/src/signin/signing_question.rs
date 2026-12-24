//! The questions of a signing program (the passphrase of a key, the PIN of a security key) while a commit is made.
//!
//! Unlike an operation that talks to a server, one that signs does not run again after the answer: its hooks have run and a
//! merge is in progress. So the engine waits on its worker until the person has answered, and starts only the program again.
//! The dialog, the answer and Cancel are those of [`SignInFlow`].

use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::{mpsc as questions, oneshot};
use futures::future::{Either, select};
use gpui::{AsyncApp, Entity};
use sgd_core::{Cancel, SigningQuestion};

use super::dialogs::{PassphraseDialog, SshQuestionDialog};
use super::flow::SignInFlow;
use crate::dialogs::DialogService;

/// A question on its way from the worker to the window.
pub struct Question {
    error: anyhow::Error,
    cancel: Cancel,
    answered: mpsc::Sender<bool>,
    /// Ends when the worker no longer waits (the operation was cancelled elsewhere): the dialog goes too.
    given_up: oneshot::Receiver<()>,
}

/// What the engine calls, and where its questions arrive. The caller never waits past a Cancel or the end of the window.
pub fn channel() -> (SigningQuestion, questions::UnboundedReceiver<Question>) {
    let (sender, receiver) = questions::unbounded();
    let ask: SigningQuestion = Arc::new(move |error, cancel: &Cancel| {
        let (answered, answer) = mpsc::channel();
        let (_waits, given_up) = oneshot::channel();
        if sender.unbounded_send(Question { error, cancel: cancel.clone(), answered, given_up }).is_err() {
            return false;
        }
        loop {
            match answer.recv_timeout(Duration::from_millis(50)) {
                Ok(answered) => return answered,
                Err(mpsc::RecvTimeoutError::Disconnected) => return false,
                Err(mpsc::RecvTimeoutError::Timeout) if cancel.is_cancelled() => return false,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    });
    (ask, receiver)
}

/// Shows a dialog for each question, one after the other, until `flow` gives none (the window is gone).
pub async fn answer(
    mut questions: questions::UnboundedReceiver<Question>,
    dialogs: Entity<DialogService>,
    flow: impl Fn(&mut AsyncApp) -> Option<Rc<SignInFlow>>,
    cx: &mut AsyncApp,
) {
    while let Some(Question { error, cancel, answered, given_up }) = questions.next().await {
        let Some(flow) = flow(cx) else { return };
        let mut question = Some(error);
        let mut in_dialog = cx.clone();
        // (the operation holds the write and looks itself at what changed while the person was asked)
        let run = flow.run(&cancel, &|_| true, &mut in_dialog, async |_| match question.take() {
            Some(question) => Err(question),
            None => Ok(()),
        });
        let given = match select(Box::pin(run), given_up).await {
            Either::Left((result, _)) => result.is_ok(),
            Either::Right((_, run)) => {
                close(&dialogs, cx);
                run.await.is_ok()
            }
        };
        let _ = answered.send(given);
    }
}

fn close(dialogs: &Entity<DialogService>, cx: &mut AsyncApp) {
    let open: Vec<_> =
        dialogs.read_with(cx, |dialogs, _| dialogs.current().into_iter().chain(dialogs.covered()).cloned().collect());
    for dialog in open {
        let signs = cx.update(|cx| {
            dialog.downcast::<PassphraseDialog>().is_some_and(|dialog| dialog.read(cx).is_for_signing())
                || dialog.downcast::<SshQuestionDialog>().is_some_and(|dialog| dialog.read(cx).is_for_signing())
        });
        if signs {
            cx.update(|cx| dialog.cancel(cx));
        }
    }
}
