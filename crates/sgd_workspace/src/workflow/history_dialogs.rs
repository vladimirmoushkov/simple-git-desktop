//! Port of `Workflow/HistoryDialogs.cs`: `SquashDialog` ("Squash 3 commits"). `UndoCommitDialog`, the other dialog of
//! that file, is `undo_commit_dialog.rs` (ported with `ChangesActions`).
//!
//! The exact range (oldest and newest short IDs, the count, the branch), the commits it replaces and the combined
//! message (oldest first, separated by blank lines) to edit. The primary button needs a message.

use gpui::{App, Context, EventEmitter};

use super::SquashPlan;
use crate::dialogs::{DialogEvent, DialogModel, DialogState};

/// One replaced commit in the dialog's list (C#: `SquashedCommit`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SquashedCommit {
    pub short_id: String,
    pub subject: String,
}

/// C#: `SquashDialog`.
pub struct SquashDialog {
    state: DialogState,
    pub plan: SquashPlan,
    /// The commits being replaced, newest first as History lists them.
    pub commits: Vec<SquashedCommit>,
    message: String,
    /// The text the dialog itself put in the field: the user edited it when the field holds anything else.
    filled: String,
}

impl SquashDialog {
    /// The footer note when the full messages arrive after the user edited the field.
    pub const EDITS_KEPT: &'static str = "Full messages loaded; your edits are kept.";
    /// The footer note when the full messages could not be read.
    pub const SUBJECTS_KEPT: &'static str = "The full messages could not be read; the message keeps the subjects.";

    /// Opens at once on the subjects History already shows (oldest first, as the full messages will be);
    /// `messages_loaded` brings the full messages.
    pub fn new(plan: SquashPlan) -> Self {
        let subjects: Vec<String> = plan.oldest_first.iter().map(|commit| commit.subject.clone()).collect();
        Self::with_messages(plan, &subjects)
    }

    pub fn with_messages(plan: SquashPlan, messages_oldest_first: &[String]) -> Self {
        let mut state = DialogState::new(format!("Squash {} commits", plan.oldest_first.len()));
        let message = Self::combine(messages_oldest_first);
        state.subtitle =
            Some(format!("They become one commit on {}. Later commits are kept on top of it.", plan.branch).into());
        state.primary_text = "Squash commits".into();
        state.width = 600.0;
        let commits = plan
            .oldest_first
            .iter()
            .rev()
            .map(|commit| SquashedCommit { short_id: commit.short_id().to_string(), subject: commit.subject.clone() })
            .collect();
        Self { state, plan, commits, filled: message.clone(), message }
    }

    /// The exact range, for the target line ("a1b2c3d4 … e5f6a7b8 (3 commits) on main").
    pub fn range_text(&self) -> String {
        self.plan.range_text()
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn set_message(&mut self, value: &str, cx: &mut Context<Self>) {
        if self.message != value {
            self.message = value.to_string();
            self.state.error = None;
            cx.notify();
        }
    }

    pub fn message_hint(&self) -> &'static str {
        if self.message.trim().is_empty() {
            "Enter a commit message before applying the squash."
        } else {
            "The first line becomes the subject."
        }
    }

    pub fn message_missing(&self) -> bool {
        self.message.trim().is_empty()
    }

    /// The user changed the text the dialog put in the message field.
    pub fn is_edited(&self) -> bool {
        self.message != self.filled
    }

    /// Says under the title that the commits are on the remote (`published_note`).
    pub(super) fn note_published(&mut self, note: Option<String>, cx: &mut Context<Self>) {
        self.state.add_to_subtitle(note, cx);
    }

    /// The full messages arrived behind the open dialog: they replace the subjects unless the user has edited the
    /// field; then the user's text stays and the footer says the messages loaded.
    pub fn messages_loaded(&mut self, messages_oldest_first: &[String], cx: &mut Context<Self>) {
        if self.is_edited() {
            self.state.set_loading_text(Some(Self::EDITS_KEPT.into()));
            cx.notify();
            return;
        }
        self.filled = Self::combine(messages_oldest_first);
        let filled = self.filled.clone();
        self.set_message(&filled, cx);
    }

    /// The full messages could not be read: the field keeps what it has and the footer says so.
    pub fn messages_failed(&mut self, cx: &mut Context<Self>) {
        self.state.set_loading_text(Some(Self::SUBJECTS_KEPT.into()));
        cx.notify();
    }

    /// Messages oldest first, each without trailing blanks, empty ones dropped, separated by a blank line.
    pub fn combine(messages_oldest_first: &[String]) -> String {
        messages_oldest_first
            .iter()
            .map(|message| message.trim_end())
            .filter(|message| !message.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

impl EventEmitter<DialogEvent> for SquashDialog {}

impl DialogModel for SquashDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, _cx: &App) -> bool {
        !self.state.is_busy() && !self.message.trim().is_empty()
    }
}
