//! Diagnostics for the renders (like `dialogs::samples`): `SGD_STATUS_DEMO=<state>` puts the status row into a state
//! a moment after the window exists, so that `tools/gpui/capture.cs` can photograph states that need a running Git
//! operation or a click that is not reachable. It never runs unless the variable is set, and writes nothing.
//!
//! States: `busy` (a fetch at 42 %), `busy-plain` (no progress yet), `busy-long` (a long operation text), `error`,
//! `error-long`, `notice` (one button), `notice-two` (two buttons), `notice-long` (a notice longer than the row, with a
//! button).

use gpui::{App, Entity, SharedString, Window};
use sgd_workspace::operations::{NoticeAction, OperationError, OperationHandle, OperationOptions, OperationTracker};
use sgd_workspace::shell::ShellViewModel;

/// What stays alive while the render is taken: the running operation.
struct Running(#[allow(dead_code)] OperationHandle);

impl gpui::Global for Running {}

pub fn run_from_environment(shell: &Entity<ShellViewModel>, _window: &mut Window, cx: &mut App) {
    let Some(state) = std::env::var("SGD_STATUS_DEMO").ok() else { return };
    let operations = shell.read(cx).operations().clone();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
        cx.update(|cx| apply(state.trim(), &operations, cx));
    })
    .detach();
}

fn apply(state: &str, operations: &Entity<OperationTracker>, cx: &mut App) {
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
        "notice" | "notice-two" | "notice-long" => {
            let (text, actions): (SharedString, Vec<NoticeAction>) = match state {
                "notice" => (
                    "Git speed-ups turned on for orchard".into(),
                    vec![NoticeAction::new("Undo", |_, _| {}).with_tooltip("Turn Git's speed-ups off again")],
                ),
                "notice-two" => (
                    "Speed up Git for 3 repositories in your list?".into(),
                    vec![
                        NoticeAction::new("Speed up", |_, _| {})
                            .with_tooltip("Turn on Git's file monitor and untracked cache"),
                        NoticeAction::new("Not now", |_, _| {}).with_tooltip("Ask no more"),
                    ],
                ),
                _ => (
                    format!("Git speed-ups turned on for {long_name}").into(),
                    vec![NoticeAction::new("Undo", |_, _| {}).with_tooltip("Turn Git's speed-ups off again")],
                ),
            };
            operations.update(cx, |tracker, cx| tracker.show_notice(Some(text), actions, cx));
        }
        other => log::warn!("SGD_STATUS_DEMO: no state named {other}"),
    }
}
