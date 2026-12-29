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
/// same one for Undo). `None` when they are not there, and without an
/// upstream on a remote.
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
    note_of(&remote, oldest, newest, |commit| git.is_on_upstream(location, commit))
}

/// [`published_note`] once the remote is known; `is_there` asks whether a commit is on it.
fn note_of(
    remote: &str,
    oldest: &str,
    newest: &str,
    is_there: impl Fn(&str) -> anyhow::Result<Option<bool>>,
) -> Option<String> {
    let what = if oldest == newest { "it" } else { "them" };
    match is_there(oldest) {
        Ok(Some(true)) => {}
        Ok(_) => return None,
        Err(error) => return Some(unchecked_note(&error, remote, what)),
    }
    // The oldest one is there, so some are: a second question without an answer does not take the warning away.
    let all = oldest == newest || matches!(is_there(newest), Ok(Some(true)));
    let which = if all { "Already" } else { "Some are already" };
    Some(format!("{which} on {remote}: the next push must replace {what}."))
}

/// A question without an answer must not read as "not on the remote": it says that it was not looked at.
fn unchecked_note(error: &anyhow::Error, remote: &str, what: &str) -> String {
    let why = match sgd_core::busy(error) {
        Some(_) => ": another program is using the repository",
        None => "",
    };
    format!("Whether {remote} already has {what} could not be checked{why}.")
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
        state.subtitle = Some(SharedString::from(if commit.parents.is_empty() {
            format!("It is the first one: {branch} will have no commits.")
        } else {
            format!("{branch} moves back to the commit before it.")
        }));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn busy() -> anyhow::Error {
        anyhow::Error::new(sgd_core::Busy { operation: "undo".into(), reason: "a file is in use".into() })
    }

    #[test]
    fn a_first_question_without_an_answer_says_that_the_remote_was_not_looked_at() {
        assert_eq!(
            note_of("origin", "a", "a", |_| Err(busy())).as_deref(),
            Some("Whether origin already has it could not be checked: another program is using the repository.")
        );
        assert_eq!(
            note_of("origin", "a", "b", |_| Err(anyhow::anyhow!("an object is missing"))).as_deref(),
            Some("Whether origin already has them could not be checked.")
        );
        assert_eq!(note_of("origin", "a", "b", |_| Ok(Some(false))), None);
    }

    #[test]
    fn a_second_question_without_an_answer_keeps_the_warning() {
        for error in [busy as fn() -> anyhow::Error, || anyhow::anyhow!("an object is missing")] {
            let note = note_of("origin", "a", "b", |commit| if commit == "a" { Ok(Some(true)) } else { Err(error()) });
            assert_eq!(note.as_deref(), Some("Some are already on origin: the next push must replace them."));
        }
        assert_eq!(
            note_of("origin", "a", "b", |_| Ok(Some(true))).as_deref(),
            Some("Already on origin: the next push must replace them.")
        );
    }
}
