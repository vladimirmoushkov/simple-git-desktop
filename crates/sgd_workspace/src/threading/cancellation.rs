//! Waiting for a `Cancel` on the UI thread: the counterpart of C#'s `operation.Token.Register(() => _ui.Post(...))`.
//! A read's task awaits its work and `cancelled(token)` together; whichever comes first decides.

use std::future::Future;

use futures::channel::oneshot;
use sgd_core::Cancel;

/// Resolves when `cancel` is cancelled (at once if it already is); never when the token is dropped uncancelled.
pub fn cancelled(cancel: &Cancel) -> impl Future<Output = ()> + 'static {
    let (sender, receiver) = oneshot::channel::<()>();
    let registration = cancel.on_cancel(move || {
        let _ = sender.send(());
    });
    async move {
        let _registration = registration;
        if receiver.await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Awaits `work`, or gives None when `cancel` is cancelled first (no token: the work's value).
pub async fn unless_cancelled<T>(work: impl Future<Output = T>, cancel: Option<Cancel>) -> Option<T> {
    let Some(cancel) = cancel else { return Some(work.await) };
    let work = std::pin::pin!(work);
    let signal = std::pin::pin!(cancelled(&cancel));
    match futures::future::select(work, signal).await {
        futures::future::Either::Left((value, _)) => Some(value),
        futures::future::Either::Right(_) => None,
    }
}
