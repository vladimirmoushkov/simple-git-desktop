//! Background work that must not end the app. A panic on a worker thread of GPUI's executor ends the whole process on
//! Windows (the work runs in a callback of the system's thread pool, which cannot unwind). The built-in Git engine
//! reads data of other people's servers and repositories, so a mistake in it must become an error message instead.

use futures::FutureExt as _;
use std::any::Any;
use std::future::Future;
use std::panic::AssertUnwindSafe;

/// A panic in background work, as an error. The text names the app as the cause and says what to do: for a write
/// nobody knows how far it came.
#[derive(Debug)]
pub struct InternalError {
    detail: String,
}

impl InternalError {
    fn from_panic(payload: &(dyn Any + Send)) -> Self {
        let detail = payload
            .downcast_ref::<&str>()
            .map(|text| text.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "no details".to_string());
        Self { detail }
    }
}

impl std::fmt::Display for InternalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "An internal error stopped this action. It may be incomplete: check the changes and the branch before you \
             go on.\n\nInternal error: {}",
            self.detail
        )
    }
}

impl std::error::Error for InternalError {}

/// `work`, with a panic turned into an [`InternalError`]. What the work held is released as for an early return
/// (a lock file of the engine is removed by its owner's `Drop`).
pub async fn guarded<T>(work: impl Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    match AssertUnwindSafe(work).catch_unwind().await {
        Ok(result) => result,
        Err(payload) => Err(InternalError::from_panic(payload.as_ref()).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_becomes_an_error_and_a_result_stays_a_result() {
        let panicked: anyhow::Result<()> =
            futures::executor::block_on(guarded(async { panic!("a name that is not UTF-8: {}", 7) }));
        let error = panicked.unwrap_err();
        assert!(error.downcast_ref::<InternalError>().is_some());
        let text = error.to_string();
        assert!(text.starts_with("An internal error stopped this action. It may be incomplete"), "{text}");
        assert!(text.ends_with("Internal error: a name that is not UTF-8: 7"), "{text}");
        assert_eq!(futures::executor::block_on(guarded(async { Ok(3) })).unwrap(), 3);
        let failed = futures::executor::block_on(guarded::<()>(async { anyhow::bail!("fatal: no such remote") }));
        assert_eq!(failed.unwrap_err().to_string(), "fatal: no such remote");
    }
}
