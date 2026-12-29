//! One attempt after another of a write, with the questions between them: how the header's remote operations and the
//! writes that may first need large files run.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{AsyncApp, Entity, SharedString};

use super::{CheckoutChanged, SignInFlow};
use crate::operations::{OperationHandle, OperationTracker};
use crate::threading::guarded;

/// How it ended. The tracker has been told already.
pub(crate) struct Asked<T> {
    /// What the attempt gave, when it succeeded.
    pub value: Option<T>,
    /// Another checkout was there after a question, so nothing was tried again.
    pub checkout_changed: bool,
    /// What went wrong beside the operation (a sign-in that could not be saved).
    pub warning: Option<String>,
}

/// Runs `attempt` on a worker for the operation `handle` until it succeeds or fails with something that is no question
/// (see [`SignInFlow::run`]), then finishes the operation in `tracker`. Without a `flow` nobody is asked and it runs once.
pub(crate) async fn run_asking<T: Send + 'static>(
    flow: Option<Rc<SignInFlow>>,
    tracker: Entity<OperationTracker>,
    handle: OperationHandle,
    notice: Option<SharedString>,
    still_valid: &dyn Fn(&mut AsyncApp) -> bool,
    attempt: Arc<dyn Fn(OperationHandle) -> anyhow::Result<T> + Send + Sync>,
    cx: &mut AsyncApp,
) -> Asked<T> {
    let (id, cancel) = (handle.id(), handle.cancel().clone());
    let once = async |cx: &mut AsyncApp| {
        let (handle, attempt) = (handle.clone(), attempt.clone());
        let work = handle.clone();
        cx.background_executor().spawn(guarded(handle.job(async move { attempt(work) }))).await
    };
    let result = match &flow {
        Some(flow) => flow.run(&cancel, still_valid, cx, once).await,
        None => once(cx).await,
    };
    let checkout_changed = matches!(&result, Err(error) if error.downcast_ref::<CheckoutChanged>().is_some());
    let warning = flow.and_then(|flow| flow.take_warnings().into_iter().next());
    let succeeded = tracker.update(cx, |tracker, cx| tracker.finish(id, &result, notice, cx));
    Asked { value: result.ok().filter(|_| succeeded), checkout_changed, warning }
}
