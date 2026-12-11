//! Port of `UndoCommitDialog` from `Workflow/HistoryDialogs.cs` (the rest of that file belongs to History's actions).
//!
//! "Undo the latest commit?": names the commit and the branch, and says where the changes go. Moving the branch is not
//! the default: Enter and the initial focus are on Cancel (R32's default). The composer's strip and History's "Undo
//! commit" share it.

use gpui::{EventEmitter, SharedString};
use sgd_core::Commit;

use crate::dialogs::{DialogEvent, DialogModel, DialogState};

/// C#: `UndoCommitDialog`.
pub struct UndoCommitDialog {
    state: DialogState,
    pub commit: Commit,
    pub branch: String,
    explanation: Option<String>,
    /// A draft is in the commit message box: it stays and the undone commit's message is not restored (PARITY §6), so
    /// the dialog says that instead of promising the message back.
    pub keeps_draft: bool,
}

impl UndoCommitDialog {
    /// `explanation`: where the changes go when the caller knows it (the composer knows the index); else the general
    /// rule.
    pub fn new(commit: Commit, branch: impl Into<String>, explanation: Option<String>, keeps_draft: bool) -> Self {
        let branch = branch.into();
        let mut state = DialogState::new("Undo the latest commit?");
        state.subtitle = Some(SharedString::from(format!("{branch} moves back to the commit before it.")));
        state.primary_text = "Undo commit".into();
        state.destructive = true;
        Self { state, commit, branch, explanation, keeps_draft }
    }

    /// "1f970a32  Fix the parser" (two spaces).
    pub fn target(&self) -> String {
        format!("{}  {}", self.commit.short_id(), self.commit.subject)
    }

    /// What happens to the undone commit's message, by whether a draft is in the box when the dialog opens.
    pub fn message_line(keeps_draft: bool) -> &'static str {
        if keeps_draft {
            "The draft in the commit message box stays; the undone commit's message is not restored."
        } else {
            "The message goes back to the commit message box."
        }
    }

    pub fn explanation(&self) -> String {
        let general = "The changes stay in this checkout. Git keeps them staged when the index already contains staged changes; \
                       otherwise they become unstaged changes.";
        format!("{} {}", self.explanation.as_deref().unwrap_or(general), Self::message_line(self.keeps_draft))
    }
}

impl EventEmitter<DialogEvent> for UndoCommitDialog {}

impl DialogModel for UndoCommitDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }
}
