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
    /// A read changed nothing, so its message does not tell the person to check the changes.
    reading: bool,
}

impl InternalError {
    fn from_panic(payload: &(dyn Any + Send), reading: bool) -> Self {
        let detail = payload
            .downcast_ref::<&str>()
            .map(|text| text.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "no details".to_string());
        Self { detail, reading }
    }

    /// The panic's own text, without the advice around it.
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// What a launch (an editor, a terminal, a web page, a download) says when it panicked: the program may or may not
    /// have been started, and nothing is known about what it shows.
    pub fn launch_text(&self) -> String {
        format!(
            "An internal error stopped this before it was known whether the program or the page was opened: look \
             before you try again.\n\nInternal error: {}",
            self.detail
        )
    }

    /// The error for the status row (`OperationTracker::report_error`), under `operation`'s name.
    pub fn operation_error(&self, operation: Option<&str>) -> crate::operations::OperationError {
        crate::operations::OperationError::from_text(&self.to_string(), operation)
    }
}

impl std::fmt::Display for InternalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.reading {
            write!(
                f,
                "An internal error stopped this read. Nothing was changed, and what it would have shown is not \
                 known: try again.\n\nInternal error: {}",
                self.detail
            )
        } else {
            write!(
                f,
                "An internal error stopped this action. It may be incomplete: check the changes and the branch before \
                 you go on.\n\nInternal error: {}",
                self.detail
            )
        }
    }
}

impl std::error::Error for InternalError {}

/// `work`, with a panic turned into an [`InternalError`]. What the work held is released as for an early return
/// (a lock file of the engine is removed by its owner's `Drop`).
pub async fn guarded<T>(work: impl Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    match AssertUnwindSafe(work).catch_unwind().await {
        Ok(result) => result,
        Err(payload) => Err(InternalError::from_panic(payload.as_ref(), false).into()),
    }
}

/// [`guarded`] for a read: the message says that nothing was changed.
pub async fn guarded_read<T>(work: impl Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    match AssertUnwindSafe(work).catch_unwind().await {
        Ok(result) => result,
        Err(payload) => Err(InternalError::from_panic(payload.as_ref(), true).into()),
    }
}

/// `work`, for background work that returns a plain value (a flag, an option, a list): a panic is an
/// [`InternalError`] the caller must look at. It is never turned into a value: a read that panicked does not say
/// "clean", "empty", "absent" or "unchanged", and a check that panicked does not say "safe". Each caller decides what
/// refuses or does nothing, and where the error is shown.
pub async fn caught<T>(work: impl Future<Output = T>) -> Result<T, InternalError> {
    AssertUnwindSafe(work).catch_unwind().await.map_err(|payload| InternalError::from_panic(payload.as_ref(), true))
}

/// [`caught`] for work whose own error type can hold an [`InternalError`] (a launcher's `ShellLaunchError`): a panic is
/// that error, so it is shown where the launcher's errors are shown.
pub async fn caught_into<T, E: From<InternalError>>(work: impl Future<Output = Result<T, E>>) -> Result<T, E> {
    match caught(work).await {
        Ok(result) => result,
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// L6 of the review of the guards: a launch is not a read, and does not say "what it would have shown".
    #[test]
    fn a_launch_that_panicked_has_its_own_wording() {
        let error = InternalError::from_panic(&"boom", true);
        let text = error.launch_text();
        assert!(!text.contains("would have shown"), "{text}");
        assert!(text.contains("opened") && text.contains("boom"), "{text}");
    }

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

    #[test]
    fn a_plain_value_is_never_made_from_a_panic() {
        assert!(futures::executor::block_on(caught(async { true })).unwrap());
        let panicked = futures::executor::block_on(caught(async {
            let empty: Vec<u8> = Vec::new();
            let first: u8 = *empty.first().expect("an empty list");
            first == 0
        }));
        let error = panicked.expect_err("a panic is an error, not false and not true");
        assert_eq!(error.detail(), "an empty list");
        assert!(error.to_string().starts_with("An internal error stopped this read. Nothing was changed"), "{error}");
        let read = futures::executor::block_on(guarded_read::<()>(async { panic!("x") })).unwrap_err();
        assert!(read.to_string().starts_with("An internal error stopped this read."), "{read}");
        assert!(read.downcast_ref::<InternalError>().is_some());
    }
}
