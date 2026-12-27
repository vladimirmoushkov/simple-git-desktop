//! Port of `Dialogs/StandardDialogs.cs`: the confirmation and the message dialog.

use super::{DialogEvent, DialogModel, DialogState};
use gpui::{App, EventEmitter, SharedString};

/// "Delete worktree orchard-hotfix?": a message and the exact target the action applies to (path, branch, commit),
/// shown on its own line so it cannot be misread. A destructive confirmation never defaults to its action.
pub struct ConfirmationDialog {
    state: DialogState,
    pub message: SharedString,
    /// The exact thing affected, in monospace (a path, a branch name, a commit).
    pub target: Option<SharedString>,
    /// A second thing to say, with its own list under it.
    pub also: Option<(SharedString, SharedString)>,
    /// The second list with its paths whole, where it names them shorter: its tooltip.
    pub also_whole: Option<SharedString>,
    /// What the message has to say is still being read: the action waits for it.
    pub waiting: bool,
}

impl ConfirmationDialog {
    pub fn new(
        title: impl Into<SharedString>,
        message: impl Into<SharedString>,
        target: Option<SharedString>,
        primary_text: impl Into<SharedString>,
        destructive: bool,
    ) -> Self {
        let mut state = DialogState::new(title);
        state.primary_text = primary_text.into();
        state.destructive = destructive;
        Self { state, message: message.into(), target, also: None, also_whole: None, waiting: false }
    }

    pub fn has_target(&self) -> bool {
        self.target.as_ref().is_some_and(|t| !t.is_empty())
    }
}

impl EventEmitter<DialogEvent> for ConfirmationDialog {}

impl DialogModel for ConfirmationDialog {
    fn can_accept(&self, _cx: &App) -> bool {
        !self.dialog().is_busy() && !self.waiting
    }

    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }
}

/// A message with an optional expandable details section (full Git output). One button: Close.
pub struct MessageDialog {
    state: DialogState,
    pub message: SharedString,
    pub details: Option<SharedString>,
    pub is_error: bool,
    pub show_details: bool,
}

impl MessageDialog {
    pub fn new(
        title: impl Into<SharedString>,
        message: impl Into<SharedString>,
        details: Option<&str>,
        is_error: bool,
    ) -> Self {
        let message: SharedString = message.into();
        let details = details
            .map(str::trim)
            .filter(|d| !d.is_empty() && *d != message.trim())
            .map(|d| SharedString::from(d.to_string()));
        let mut state = DialogState::new(title);
        state.primary_text = "Close".into();
        state.cancel_text = None;
        state.width = if details.is_some() { 560.0 } else { 440.0 };
        Self { state, message, details, is_error, show_details: false }
    }

    pub fn has_details(&self) -> bool {
        self.details.is_some()
    }

    pub fn toggle_details(&mut self) {
        self.show_details = !self.show_details;
    }
}

impl EventEmitter<DialogEvent> for MessageDialog {}

impl DialogModel for MessageDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }
}
