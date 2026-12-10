//! Cancellation: a cloneable token (C#: `CancellationToken` and its source in one) and the error a cancelled operation
//! returns (C#: `OperationCanceledException`).

use anyhow::Result;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// A cancellation token. Clones share one state: `cancel()` on any of them cancels all. Long operations of `Git` take
/// `&Cancel`; cancelling stops the Git process tree the way `ProcessTree.cs` does, and the call then returns an error
/// for which [`is_cancelled`] is true.
#[derive(Clone, Default)]
pub struct Cancel {
    state: Arc<State>,
}

#[derive(Default)]
struct State {
    cancelled: AtomicBool,
    next_id: AtomicU64,
    callbacks: Mutex<Vec<(u64, Callback)>>,
}

type Callback = Box<dyn FnOnce() + Send>;

impl std::fmt::Debug for Cancel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cancel({})", if self.is_cancelled() { "cancelled" } else { "active" })
    }
}

impl Cancel {
    /// A token that is not cancelled (C#: a new `CancellationTokenSource`'s token; `CancellationToken.None` is any
    /// token nobody cancels).
    pub fn new() -> Cancel {
        Cancel::default()
    }

    /// Cancels the token and runs the callbacks registered so far, on this thread. Repeated calls do nothing.
    pub fn cancel(&self) {
        if self.state.cancelled.swap(true, Ordering::SeqCst) {
            return;
        }
        let callbacks = std::mem::take(&mut *self.state.callbacks.lock().unwrap());
        for (_, callback) in callbacks {
            callback();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::SeqCst)
    }

    /// C#: `token.ThrowIfCancellationRequested()`.
    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() { Err(anyhow::Error::new(Cancelled)) } else { Ok(()) }
    }

    /// C#: `token.Register`. The callback runs once, on the thread that cancels, or at once (on this thread) when the
    /// token is already cancelled. Dropping the registration removes a callback that has not run.
    pub(crate) fn register(&self, callback: impl FnOnce() + Send + 'static) -> Registration {
        let mut callbacks = self.state.callbacks.lock().unwrap();
        // The flag is read under the lock: `cancel` sets it first and takes the list after, so a callback is either in
        // the list it takes or sees the flag here.
        if self.is_cancelled() {
            drop(callbacks);
            callback();
            return Registration { state: None, id: 0 };
        }
        let id = self.state.next_id.fetch_add(1, Ordering::Relaxed);
        callbacks.push((id, Box::new(callback)));
        Registration { state: Some(self.state.clone()), id }
    }
}

/// Keeps a callback registered (see [`Cancel::register`]).
pub(crate) struct Registration {
    state: Option<Arc<State>>,
    id: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(state) = &self.state {
            state.callbacks.lock().unwrap().retain(|(id, _)| *id != self.id);
        }
    }
}

/// The error of an operation that stopped because its [`Cancel`] was cancelled (C#: `OperationCanceledException`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The operation was cancelled.")
    }
}

impl std::error::Error for Cancelled {}

/// Whether `error` is a cancellation (C#: `catch (OperationCanceledException)`).
pub fn is_cancelled(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.is::<Cancelled>())
}

/// An argument the caller must correct (C#: `ArgumentException`), as opposed to Git's own failure (`GitError`).
#[derive(Debug, Clone)]
pub struct InvalidArgument(pub String);

impl std::fmt::Display for InvalidArgument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InvalidArgument {}

pub(crate) fn invalid_argument(message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(InvalidArgument(message.into()))
}
