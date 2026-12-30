//! Cancellation shared by the UI and the Git work it starts. C#: `CancellationTokenSource` / `CancellationToken`
//! (one type here: whoever holds a clone may cancel), and `OperationCanceledException` (`Cancelled`).
//!
//! What waits for a program (a hook, the signing program, ssh) registers with `on_cancel` to end it; long operations
//! check `is_cancelled` between steps and return `Err(Cancelled.into())`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

type Callback = Box<dyn FnOnce() + Send>;
type OnTouch = Arc<dyn Fn(bool) + Send + Sync>;

/// A cancellation token. Cloning shares it; `cancel` runs every registered callback once, on the calling thread.
#[derive(Clone, Default)]
pub struct Cancel(Arc<Inner>);

#[derive(Default)]
struct Inner {
    cancelled: AtomicBool,
    next: AtomicU64,
    callbacks: Mutex<Vec<(u64, Callback)>>,
    on_touch: Mutex<Option<OnTouch>>,
}

impl Cancel {
    pub fn new() -> Cancel {
        Cancel::default()
    }

    /// Requests cancellation. Idempotent; callbacks run once, outside the lock.
    pub fn cancel(&self) {
        if self.0.cancelled.swap(true, Ordering::SeqCst) {
            return;
        }
        let callbacks = std::mem::take(&mut *self.0.callbacks.lock().unwrap());
        for (_, callback) in callbacks {
            callback();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }

    /// Who is told when the operation begins to wait for a touch of the person's security key (`true`) and when it no
    /// longer does. Called on any thread. (The token goes with the operation to whoever waits, so it carries this too.)
    pub fn on_touch(&self, listener: Option<Arc<dyn Fn(bool) + Send + Sync>>) {
        *self.0.on_touch.lock().unwrap() = listener;
    }

    /// Tells the listener of [`Cancel::on_touch`].
    pub fn waits_for_touch(&self, waits: bool) {
        let listener = self.0.on_touch.lock().unwrap().clone();
        if let Some(listener) = listener {
            listener(waits);
        }
    }

    /// `Err(Cancelled)` once cancelled (C#: `ThrowIfCancellationRequested`).
    pub fn check(&self) -> Result<(), Cancelled> {
        if self.is_cancelled() { Err(Cancelled) } else { Ok(()) }
    }

    /// Runs `callback` when the token is cancelled, at once if it already is. Dropping the registration unregisters
    /// the callback (C#: `CancellationToken.Register` and disposing its registration).
    #[must_use = "dropping the registration unregisters the callback"]
    pub fn on_cancel(&self, callback: impl FnOnce() + Send + 'static) -> Registration {
        let id = self.0.next.fetch_add(1, Ordering::Relaxed);
        {
            let mut callbacks = self.0.callbacks.lock().unwrap();
            if !self.is_cancelled() {
                callbacks.push((id, Box::new(callback)));
                return Registration { token: Some(self.clone()), id };
            }
        }
        callback();
        Registration { token: None, id }
    }

    /// A token that is cancelled when this one is, and can also be cancelled on its own (C#:
    /// `CancellationTokenSource.CreateLinkedTokenSource`). The link holds the child until the parent is cancelled or
    /// dropped; keep the returned `Linked` as long as the child is in use.
    pub fn child(&self) -> Linked {
        let child = Cancel::new();
        let weak = Arc::downgrade(&child.0);
        let registration = self.on_cancel(move || {
            if let Some(inner) = weak.upgrade() {
                Cancel(inner).cancel();
            }
        });
        Linked { token: child, _registration: registration }
    }
}

impl std::fmt::Debug for Cancel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cancel").field("cancelled", &self.is_cancelled()).finish()
    }
}

/// A callback registered with `Cancel::on_cancel`; dropping it unregisters the callback.
pub struct Registration {
    token: Option<Cancel>,
    id: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            token.0.callbacks.lock().unwrap().retain(|(id, _)| *id != self.id);
        }
    }
}

/// A child token linked to a parent (`Cancel::child`). Derefs to the child.
pub struct Linked {
    token: Cancel,
    _registration: Registration,
}

impl Linked {
    pub fn token(&self) -> &Cancel {
        &self.token
    }
}

impl std::ops::Deref for Linked {
    type Target = Cancel;
    fn deref(&self) -> &Cancel {
        &self.token
    }
}

/// Says when long work is no longer wanted: a [`Cancel`], or what the owner of a scan has instead of one.
pub(crate) trait Stop {
    fn is_stopped(&self) -> bool;
}

impl Stop for Cancel {
    fn is_stopped(&self) -> bool {
        self.is_cancelled()
    }
}

/// A question that says "stop".
pub(crate) struct StopWhen<'a>(pub &'a dyn Fn() -> bool);

impl Stop for StopWhen<'_> {
    fn is_stopped(&self) -> bool {
        (self.0)()
    }
}

/// Cancels when it is dropped. A task that is given up drops what it holds, so the read it started ends, too.
pub struct CancelOnDrop(pub Cancel);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// The error of cancelled work (C#: `OperationCanceledException`). Find it in an `anyhow::Error` with
/// `is_cancelled`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The operation was canceled.")
    }
}

impl std::error::Error for Cancelled {}

/// The error, or one of its causes, is `Cancelled`.
pub fn is_cancelled(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.is::<Cancelled>())
}

/// A caller's argument was refused before any work started (C#: `ArgumentException`). Added by the sync port.
#[derive(Debug, Clone, PartialEq, Eq)]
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn cancel_runs_callbacks_once_and_late_registrations_at_once() {
        let token = Cancel::new();
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        let _first = token.on_cancel(move || {
            c.fetch_add(1, Ordering::SeqCst);
        });
        token.cancel();
        token.cancel();
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let c = count.clone();
        let _late = token.on_cancel(move || {
            c.fetch_add(10, Ordering::SeqCst);
        });
        assert_eq!(count.load(Ordering::SeqCst), 11);
        assert!(token.check().is_err());
    }

    #[test]
    fn dropped_registration_does_not_run() {
        let token = Cancel::new();
        let ran = Arc::new(AtomicBool::new(false));
        let r = ran.clone();
        drop(token.on_cancel(move || r.store(true, Ordering::SeqCst)));
        token.cancel();
        assert!(!ran.load(Ordering::SeqCst));
    }

    #[test]
    fn child_follows_parent_but_not_the_reverse() {
        let parent = Cancel::new();
        let child = parent.child();
        child.cancel();
        assert!(!parent.is_cancelled());
        let other = parent.child();
        parent.cancel();
        assert!(other.is_cancelled());
    }

    #[test]
    fn cancelled_is_found_in_an_error_chain() {
        let error = anyhow::Error::new(Cancelled).context("fetch");
        assert!(is_cancelled(&error));
        assert!(!is_cancelled(&anyhow::anyhow!("other")));
    }
}
