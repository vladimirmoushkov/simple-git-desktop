//! Port of `UndoCommitDialog` from `Workflow/HistoryDialogs.cs` (the rest of that file belongs to History's actions).
//!
//! "Undo the latest commit?": names the commit and the branch, and says where the changes go. Moving the branch is not
//! the default: Enter and the initial focus are on Cancel (R32's default). The composer's strip and History's "Undo
//! commit" share it.

use gpui::{Context, EventEmitter, SharedString};
use sgd_core::{Commit, Git, RepositoryLocation};

use crate::dialogs::{DialogEvent, DialogModel, DialogState};

/// What Undo and Squash add to their question when the commits they replace are on the remote: the next push would have
/// to replace them there, over what others may have built on them. `oldest` and `newest` are the replaced commits (the
/// same one for Undo). `None` when they are not there, and when nothing is known: no upstream on a remote, or an error.
pub(super) fn published_note(
    git: &Git,
    location: &RepositoryLocation,
    upstream: Option<&str>,
    oldest: &str,
    newest: &str,
) -> Option<String> {
    let upstream = upstream?;
    // An upstream that is a branch of this repository has no remote to push to.
    let remote = git
        .list_remotes(location)
        .ok()?
        .into_iter()
        .filter(|remote| upstream.strip_prefix(remote.as_str()).is_some_and(|rest| rest.starts_with('/')))
        .max_by_key(String::len)?;
    if git.is_on_upstream(location, oldest).ok()? != Some(true) {
        return None;
    }
    let what = if oldest == newest { "it" } else { "them" };
    let all = oldest == newest || git.is_on_upstream(location, newest).ok()? == Some(true);
    let which = if all { "Already" } else { "Some are already" };
    Some(format!("{which} on {remote}: the next push must replace {what}."))
}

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

    /// Asks behind the open dialog whether the commit is on the remote, and says so under the title if it is.
    pub(super) fn read_published(
        &mut self,
        git: Git,
        location: RepositoryLocation,
        upstream: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let commit = self.commit.id.clone();
        drop(self.load_behind(
            "",
            move |_| async move { Ok(published_note(&git, &location, upstream.as_deref(), &commit, &commit)) },
            |dialog, note, cx| dialog.state.add_to_subtitle(note, cx),
            |_, _, _| {},
            cx,
        ));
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
        let general = "The changes stay in this checkout. They stay staged when the index already contains staged changes; \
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
