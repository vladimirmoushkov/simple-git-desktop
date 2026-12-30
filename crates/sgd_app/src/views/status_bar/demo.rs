//! Status-row states for the renders (`selfcheck::shots`), like `dialogs::samples`: `apply` puts the row into a state
//! that needs a running Git operation or a click that a render cannot make. It writes nothing. (It replaces the
//! `SGD_STATUS_DEMO` environment variable, which shipped in every build.)
//!
//! States: see `STATES`: `busy` (a fetch at 42 %), `busy-plain` (no progress yet), `busy-long` (a long operation text),
//! `error`, `error-long`, `notice` (one button), `notice-two` (two buttons), `notice-long` (a notice longer than the
//! row, with a button).

use gpui::{App, Entity, SharedString};
use sgd_workspace::operations::{NoticeAction, OperationError, OperationHandle, OperationOptions, OperationTracker};

/// What stays alive while the render is taken: the running operation.
struct Running(#[allow(dead_code)] OperationHandle);

impl gpui::Global for Running {}

/// The states `apply` knows.
pub const STATES: &[&str] =
    &["busy", "busy-plain", "busy-long", "error", "error-long", "notice", "notice-two", "notice-long", "copied-path"];

/// Puts the status row into `state`; false for an unknown name.
pub fn apply(state: &str, operations: &Entity<OperationTracker>, cx: &mut App) -> bool {
    let long_name = format!("orchard-with-a-very-long-repository-name-{}", "north-field-".repeat(8));
    match state {
        "busy" | "busy-plain" | "busy-long" => {
            let text = if state == "busy-long" {
                format!("Fetching {long_name} and every remote it has, then reading the new commits…")
            } else {
                "Fetching origin…".to_string()
            };
            let started = operations.update(cx, |tracker, cx| tracker.start(text, OperationOptions::WRITE, cx));
            if let Ok(handle) = started {
                if state != "busy-plain" {
                    handle.report(Some("Receiving objects…"), Some(0.42));
                }
                cx.set_global(Running(handle));
            }
        }
        "error" | "error-long" => {
            let text = if state == "error" {
                "Push was rejected.\nhint: Updates were rejected because the remote contains work that you do not have locally.".to_string()
            } else {
                format!(
                    "fatal: unable to access 'https://example.com/{long_name}.git/': Could not resolve host: example.com"
                )
            };
            operations
                .update(cx, |tracker, cx| tracker.report_error(OperationError::from_text(&text, Some("Pushing…")), cx));
        }
        // The Copy relative path confirmation, without touching the system clipboard.
        "copied-path" => {
            operations
                .update(cx, |tracker, cx| tracker.show_notice(Some("Copied src/Irrigation.cs".into()), Vec::new(), cx));
        }
        "notice" | "notice-two" | "notice-long" => {
            let (text, actions): (SharedString, Vec<NoticeAction>) = match state {
                "notice" => (
                    "Cherry-picked 2 commits to feature/x".into(),
                    vec![NoticeAction::new("Show", |_, _| {}).with_tooltip("Select the 2 new commits in History")],
                ),
                "notice-two" => (
                    "Simple Git Desktop 0.35.0 is available".into(),
                    vec![
                        NoticeAction::new("Download", |_, _| {})
                            .with_tooltip("Open the release on GitHub to download it"),
                        NoticeAction::new("Skip this version", |_, _| {}).with_tooltip("Don't offer 0.35.0 again"),
                    ],
                ),
                _ => (
                    format!("Cherry-picked 2 commits to {long_name}").into(),
                    vec![NoticeAction::new("Show", |_, _| {}).with_tooltip("Select the 2 new commits in History")],
                ),
            };
            operations.update(cx, |tracker, cx| tracker.show_notice(Some(text), actions, cx));
        }
        _ => return false,
    }
    true
}
