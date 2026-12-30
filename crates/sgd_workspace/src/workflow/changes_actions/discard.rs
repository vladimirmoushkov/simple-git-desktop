//! "Delete file…" and "Discard changes…" of the lists of changes: the question, the write with its copy in the stash
//! list, and Undo in the status row. The engine is `Git::discard` (docs/ARCHITECTURE.md, "Discarding keeps a copy
//! first").
//!
//! The question opens with its command and reads behind it what the engine sees (`Git::discard_preview`): the action
//! waits for that. When the engine cannot offer the discard, the same question says why and can only be closed.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{AppContext as _, Context, SharedString, Task};
use sgd_core::{Cancel, CannotKeep, Change, DiscardList, DiscardPreview, Discarded, Keep, WriteKind, partial_write};

use super::super::group;
use super::{ChangesActions, name};
use crate::dialogs::{ConfirmationDialog, DialogModel};
use crate::header::{BLOCKED_BY_WRITE, CHECKOUT_CHANGED};
use crate::operations::NoticeAction;
use crate::settings::PathKeys;
use crate::workflow::{
    AfterWrite, ChangeSection, ChangeSelection, ChangesWorkflow, FileItem, WorkspaceController, WorkspaceSession,
};

/// How many files the question names.
const NAMED: usize = 5;

/// A finished discard as the status row offers its Undo.
struct Undoable {
    session: Rc<WorkspaceSession>,
    /// The files that Undo brings back.
    question: Question,
    discarded: Arc<Discarded>,
}

/// What a discard asks about, from the rows as they were chosen.
struct Question {
    section: ChangeSection,
    files: Vec<Change>,
    /// The Staged list: a file that goes back is also in the Unstaged list, and what is there goes too.
    both_go: bool,
}

/// Whether the discard of this row of that list deletes the file: the last commit (Staged) or the index (Unstaged) does
/// not have it.
fn is_new(section: ChangeSection, change: &Change) -> bool {
    match section {
        ChangeSection::Unstaged => change.is_untracked,
        ChangeSection::Staged => matches!(change.index_code, 'A' | 'C'),
    }
}

/// The name that a file staged as renamed had.
fn old_name(change: &Change) -> Option<&str> {
    change.old_path.as_deref().filter(|_| change.index_code == 'R')
}

fn is_marked(code: char) -> bool {
    code != '.' && code != ' '
}

/// "1 file", "3 files".
fn files(count: usize) -> String {
    if count == 1 { "1 file".to_string() } else { format!("{} files", group(count)) }
}

fn new_files(count: usize) -> String {
    if count == 1 { "1 new file".to_string() } else { format!("{} new files", group(count)) }
}

impl Question {
    fn new(section: ChangeSection, items: &[Arc<FileItem>]) -> Question {
        let mut seen = HashSet::new();
        let files = items
            .iter()
            .filter(|item| item.staged == (section == ChangeSection::Staged))
            .filter_map(|item| item.change.clone())
            .filter(|change| seen.insert(change.path.clone()))
            .collect();
        Question { section, files, both_go: false }
    }

    /// With what the Unstaged list has of the same files: further changes, or a file that is no longer in the index but
    /// still there.
    fn beside(mut self, unstaged: &[Arc<FileItem>]) -> Question {
        if self.section == ChangeSection::Staged {
            let restored = self.files.iter().filter(|change| !is_new(self.section, change));
            let names: HashSet<&str> =
                restored.flat_map(|change| [Some(change.path.as_str()), old_name(change)]).flatten().collect();
            self.both_go = unstaged.iter().any(|item| names.contains(item.path.as_str()));
        }
        self
    }

    /// The same question about those of its files that `is_meant` takes.
    fn only(&self, is_meant: impl Fn(&Change) -> bool) -> Question {
        let files = self.files.iter().filter(|change| is_meant(change)).cloned().collect();
        Question { section: self.section, files, both_go: self.both_go }
    }

    fn list(&self) -> DiscardList {
        match self.section {
            ChangeSection::Unstaged => DiscardList::Unstaged,
            ChangeSection::Staged => DiscardList::Staged,
        }
    }

    /// The files that are deleted, and those that go back.
    fn counts(&self) -> (usize, usize) {
        let new = self.files.iter().filter(|change| is_new(self.section, change)).count();
        (new, self.files.len() - new)
    }

    /// The command's and the menu's words.
    fn label(&self) -> String {
        match self.counts() {
            (1, 0) => "Delete file…".to_string(),
            (new, 0) if new > 1 => format!("Delete {}…", files(new)),
            _ => "Discard changes…".to_string(),
        }
    }

    /// "notes.txt" for one file, else "3 files".
    fn noun(&self, count: usize) -> String {
        match self.files.as_slice() {
            [only] => name(&only.path).to_string(),
            _ => files(count),
        }
    }

    fn title(&self) -> String {
        match self.counts() {
            (new, 0) => format!("Delete {}?", self.noun(new)),
            (0, changed) => format!("Discard the changes in {}?", self.noun(changed)),
            (new, changed) => format!("Discard the changes in {} and delete {}?", files(changed), new_files(new)),
        }
    }

    fn button(&self) -> &'static str {
        if self.counts().1 == 0 { "Delete" } else { "Discard" }
    }

    /// What the files that are not deleted go back to.
    fn goes_back(&self) -> String {
        let restored: Vec<&Change> = self.files.iter().filter(|change| !is_new(self.section, change)).collect();
        let (it, goes) = if restored.len() == 1 { ("It", "goes") } else { ("They", "go") };
        match self.section {
            ChangeSection::Unstaged => {
                let staged = restored.iter().filter(|change| is_marked(change.index_code)).count();
                if staged == 0 {
                    format!("{it} {goes} back to the last commit.")
                } else if staged == restored.len() {
                    format!("{it} {goes} back to what is staged.")
                } else {
                    "They go back to what is staged, or to the last commit where nothing is staged.".to_string()
                }
            }
            ChangeSection::Staged => {
                let mut said = format!("{it} {goes} back to the last commit");
                match restored.as_slice() {
                    [only] => {
                        if let Some(old) = old_name(only) {
                            said.push_str(&format!(", as {old}"));
                        }
                    }
                    several if several.iter().any(|change| old_name(change).is_some()) => {
                        said.push_str(", the renamed ones under their old names");
                    }
                    _ => {}
                }
                said.push('.');
                if self.both_go || restored.iter().any(|change| is_marked(change.worktree_code)) {
                    said.push_str(" The staged changes and those that are not staged both go.");
                }
                said
            }
        }
    }

    /// What happens to the files. Of a new file it says only what is so for each: one that Git does not track can be in the
    /// last commit, and one that is staged as new in an older one.
    fn sentences(&self, cannot_keep: Option<CannotKeep>) -> Vec<String> {
        let (new, changed) = self.counts();
        let mut said = Vec::new();
        if changed > 0 {
            said.push(self.goes_back());
        }
        if new > 0 {
            let (them, are) = match (new, changed) {
                (1, 0) => ("the file", "The file is"),
                (_, 0) => ("these files", "These files are"),
                (1, _) => ("the new file", "The new file is"),
                _ => ("the new files", "The new files are"),
            };
            said.push(match (cannot_keep, self.section) {
                (Some(CannotKeep::NoCommit), _) => format!("{are} not in any commit."),
                (_, ChangeSection::Unstaged) => format!("Git does not track {them}."),
                (_, ChangeSection::Staged) => format!("{are} not in the last commit."),
            });
        }
        said
    }

    /// The question's sentences; the last one says what keeps the work.
    fn message(&self, cannot_keep: Option<CannotKeep>) -> String {
        let mut said = self.sentences(cannot_keep);
        said.push(
            match cannot_keep {
                None if self.files.len() == 1 => "A copy is kept in the stash list, and Undo brings it back.",
                None => "A copy is kept in the stash list, and Undo brings them back.",
                Some(CannotKeep::NoCommit) => {
                    "This can't be undone: the repository has no commit yet, so no copy can be kept."
                }
                Some(CannotKeep::TooLarge) if self.counts().0 == 1 => {
                    "This can't be undone: the new file is too large to keep a copy."
                }
                Some(CannotKeep::TooLarge) => "This can't be undone: the new files are too large to keep a copy.",
            }
            .to_string(),
        );
        if cannot_keep == Some(CannotKeep::TooLarge) && self.counts().1 > 0 {
            said.push("Choose the others alone to keep a copy of them.".to_string());
        }
        said.join(" ")
    }

    /// The file or files by path, under the message: those that are deleted first, and marked where others go back.
    fn target(&self) -> SharedString {
        let (deleted, others): (Vec<&Change>, Vec<&Change>) =
            self.files.iter().partition(|change| is_new(self.section, change));
        let is_mixed = !deleted.is_empty() && !others.is_empty();
        let named = deleted.iter().map(|change| match is_mixed {
            true => format!("{} (will be deleted)", change.path),
            false => change.path.clone(),
        });
        let mut lines: Vec<String> = named.chain(others.iter().map(|change| change.path.clone())).take(NAMED).collect();
        if self.files.len() > NAMED {
            let more = format!("and {} more", group(self.files.len() - NAMED));
            let hidden = deleted.len().saturating_sub(NAMED);
            lines.push(match is_mixed && hidden > 0 {
                true => format!("{more}, {} of them will be deleted", group(hidden)),
                false => more,
            });
        }
        lines.join("\n").into()
    }

    /// The files by path where nothing will be done with them.
    fn refused_target(&self) -> SharedString {
        let mut lines: Vec<&str> = self.files.iter().take(NAMED).map(|change| change.path.as_str()).collect();
        let more = format!("and {} more", group(self.files.len().saturating_sub(NAMED)));
        if self.files.len() > NAMED {
            lines.push(&more);
        }
        lines.join("\n").into()
    }

    /// The question as it opens, without what the reading behind it says.
    fn dialog(&self) -> ConfirmationDialog {
        ConfirmationDialog::new(self.title(), self.message(None), Some(self.target()), self.button(), true)
    }

    /// The message of the copy in the stash list.
    fn stash_message(&self) -> String {
        let first = self.files.first().map_or("", |change| name(&change.path));
        match self.files.len() {
            0 | 1 => format!("Discarded: {first}"),
            count => format!("Discarded: {first} and {} more", group(count - 1)),
        }
    }

    fn running(&self) -> String {
        match self.counts() {
            (new, 0) => format!("Deleting {}…", self.noun(new)),
            _ => format!("Discarding the changes in {}…", self.noun(self.files.len())),
        }
    }

    /// What was done: of the files in `left` nothing is claimed, the engine's notices say what became of them.
    fn done(&self, left: &[String]) -> String {
        let left: HashSet<&str> = left.iter().map(String::as_str).collect();
        self.only(|change| {
            !left.contains(change.path.as_str()) && !old_name(change).is_some_and(|old| left.contains(old))
        })
        .said_done(self.counts().1 == 0)
    }

    fn said_done(&self, deletes: bool) -> String {
        match self.counts() {
            (0, 0) if deletes => "Nothing was deleted".to_string(),
            (0, 0) => "Nothing was discarded".to_string(),
            (new, 0) => format!("Deleted {}", self.noun(new)),
            (0, changed) => format!("Discarded the changes in {}", self.noun(changed)),
            (new, changed) => format!("Discarded the changes in {} and deleted {}", files(changed), new_files(new)),
        }
    }

    fn undone(&self) -> String {
        format!("Brought back {}", self.noun(self.files.len()))
    }
}

/// A question that became a refusal: `message` says why, and nothing is left to decide: "Close" alone, which Enter and
/// Esc both press.
fn only_close(dialog: &mut ConfirmationDialog, question: &Question, message: String) {
    dialog.message = message.into();
    dialog.target = Some(question.refused_target());
    dialog.waiting = false;
    let state = dialog.dialog_mut();
    state.primary_text = "Close".into();
    state.cancel_text = None;
    state.destructive = false;
}

/// The question for `files` of the list `section` as it shows once they were read, or with `refused` in the place of
/// its sentences: for the samples, which the renders and the keyboard test open.
pub fn discard_question_sample(
    section: ChangeSection,
    files: Vec<Change>,
    refused: Option<&str>,
) -> ConfirmationDialog {
    let question = Question { section, files, both_go: false };
    let mut dialog = question.dialog();
    if let Some(reason) = refused {
        only_close(&mut dialog, &question, reason_of(&anyhow::anyhow!("{reason}")));
    }
    dialog
}

/// The engine's reason as a sentence.
fn reason_of(error: &anyhow::Error) -> String {
    let mut reason = match sgd_core::unsupported(error) {
        Some(unsupported) => unsupported.requirement.clone(),
        None => format!("{error:#}").trim_start_matches("fatal: ").to_string(),
    };
    if !reason.ends_with('.') {
        reason.push('.');
    }
    reason
}

/// `said`, then what the engine has to tell.
fn with_notices(mut said: String, notices: &[String]) -> String {
    for notice in notices {
        said.push_str(" · ");
        said.push_str(notice);
    }
    said
}

impl ChangesActions {
    /// Why the chosen rows can't be discarded, as far as the lists can know it.
    fn rows_refused(items: &[Arc<FileItem>]) -> Option<String> {
        if items.is_empty() {
            Some("Select files".to_string())
        } else if let Some(reason) = items.iter().find_map(|item| item.write_blocked) {
            Some(reason.to_string())
        } else if items.iter().any(|item| item.is_conflict()) {
            Some("Resolve the conflict first".to_string())
        } else if let Some(item) = items.iter().find(|item| item.is_submodule()) {
            Some(format!("{} is a submodule", item.path))
        } else {
            items
                .iter()
                .find(|item| item.path.ends_with('/'))
                .map(|item| format!("{} is a folder with a repository of its own", item.path))
        }
    }

    pub(super) fn discard_blocked(workspace: &WorkspaceController, changes: &ChangesWorkflow) -> Option<String> {
        let Some(session) = workspace.session() else { return Some("Open a repository first".to_string()) };
        if session.location.is_bare {
            return Some("A bare repository has no working files".to_string());
        }
        session
            .write_blocked(WriteKind::Discard)
            .or_else(|| session.status.operation.as_ref().map(|operation| format!("{operation}. Finish it first")))
            .or_else(|| Self::rows_refused(changes.selection().items()))
    }

    /// The label of the command for these rows.
    pub(super) fn discard_label(section: ChangeSection, items: &[Arc<FileItem>]) -> String {
        Question::new(section, items).label()
    }

    /// "Delete file…" or "Discard changes…" for the rows `items` of the list `section`: the question, then the write.
    pub fn discard(&mut self, section: ChangeSection, items: &[Arc<FileItem>], cx: &mut Context<Self>) -> Task<bool> {
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(false) };
        let refused = Self::rows_refused(items).is_some()
            || session.write_blocked(WriteKind::Discard).is_some()
            || session.status.operation.is_some()
            || self.operations.read(cx).is_writing();
        let unstaged = self.changes.read(cx).list_of(ChangeSection::Unstaged).clone();
        let question = Rc::new(Question::new(section, items).beside(&unstaged));
        if refused || question.files.is_empty() {
            return Task::ready(false);
        }
        let dialog = cx.new(|_| {
            let mut dialog = question.dialog();
            dialog.waiting = true;
            dialog
        });
        // what the engine saw, or that it cannot offer the discard (the question then says why itself)
        let read: Rc<RefCell<Option<Option<DiscardPreview>>>> = Rc::default();
        dialog.update(cx, |dialog, cx| {
            let (git, location) = (session.git.clone(), session.location.clone());
            let (chosen, list) = (question.files.clone(), question.list());
            let (found, failed) = (read.clone(), read.clone());
            let (shown, refused) = (question.clone(), question.clone());
            let _handled = dialog.load_behind(
                "Looking at the files…",
                move |_| async move { git.discard_preview(&location, &chosen, list) },
                move |dialog, preview: DiscardPreview, cx| {
                    dialog.message = shown.message(preview.cannot_keep).into();
                    found.replace(Some(Some(preview)));
                    dialog.waiting = false;
                    cx.notify();
                },
                move |dialog, error, cx| {
                    only_close(dialog, &refused, reason_of(&error));
                    failed.replace(Some(None));
                    cx.notify();
                },
                cx,
            );
        });
        let completion = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog, cx));
        cx.spawn(async move |this, cx| {
            let confirmed = completion.await;
            let preview = match read.take() {
                Some(Some(preview)) if confirmed => preview,
                Some(None) => {
                    // what the lists show may be what was refused
                    this.update(cx, |this, cx| this.workspace.update(cx, |workspace, cx| workspace.refresh(true, cx)))
                        .ok();
                    return false;
                }
                _ => return false,
            };
            let write = this.update(cx, |this, cx| this.write_discard(&session, question, preview, cx));
            match write {
                Ok(write) => write.await,
                Err(_) => false,
            }
        })
    }

    /// After a dialog or a click in the status row the checkout must still be open, and nothing may be writing. Else this is
    /// why nothing is done.
    fn refused_now(&self, before: &WorkspaceSession, cx: &Context<Self>) -> Option<&'static str> {
        let same = self
            .workspace
            .read(cx)
            .session()
            .is_some_and(|now| PathKeys::same(Some(&now.checkout_path()), Some(&before.checkout_path())));
        if !same {
            return Some(CHECKOUT_CHANGED);
        }
        self.operations.read(cx).is_writing().then_some(BLOCKED_BY_WRITE)
    }

    fn write_discard(
        &mut self,
        session: &Rc<WorkspaceSession>,
        question: Rc<Question>,
        preview: DiscardPreview,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        if let Some(reason) = self.refused_now(session, cx) {
            self.show_notice(reason.to_string(), cx);
            return Task::ready(false);
        }
        let keep = match preview.cannot_keep {
            None => Keep::AsStash(question.stash_message()),
            Some(_) => Keep::Nothing,
        };
        let section = question.section;
        let workflow = self.changes.read(cx);
        let before = workflow.list_of(section).clone();
        let gone: HashSet<String> = question.files.iter().map(|change| change.path.clone()).collect();
        let primary = workflow.selected().map(|item| item.path.clone());
        let select: AfterWrite = Box::new(move |unstaged, staged| {
            ChangeSelection::after_move(section, &before, &gone, primary.as_deref(), unstaged, staged)
        });
        let write = self.write(
            session,
            question.running(),
            None,
            move |git, location| git.discard(&location, &preview, &keep, None, &Cancel::new()),
            Some(select),
            cx,
        );
        let session = session.clone();
        cx.spawn(async move |this, cx| {
            let Some(discarded) = write.await else { return false };
            this.update(cx, |this, cx| this.say_discarded(&session, question, discarded, cx)).is_ok()
        })
    }

    fn say_discarded(
        &mut self,
        session: &Rc<WorkspaceSession>,
        question: Rc<Question>,
        discarded: Discarded,
        cx: &mut Context<Self>,
    ) {
        let said = with_notices(question.done(&discarded.left), &discarded.notices);
        let back = discarded.comes_back();
        let question = question.only(|change| {
            back.contains(change.path.as_str()) || old_name(change).is_some_and(|old| back.contains(old))
        });
        if question.files.is_empty() {
            return self.show_notice(said, cx);
        }
        let undo = Rc::new(Undoable { session: session.clone(), question, discarded: Arc::new(discarded) });
        self.offer_undo(said, undo, cx);
    }

    /// `said` in the status row, with "Undo" behind it.
    fn offer_undo(&self, said: String, undo: Rc<Undoable>, cx: &mut Context<Self>) {
        let button = Self::undo_button(undo, cx);
        self.operations.update(cx, |tracker, cx| tracker.show_notice(Some(said.into()), vec![button], cx));
    }

    /// A click takes the button away with what it stands beside, so each try that changed nothing makes it anew.
    fn undo_button(undo: Rc<Undoable>, cx: &Context<Self>) -> NoticeAction {
        let this = cx.weak_entity();
        let button = NoticeAction::new("Undo", move |_, cx| {
            let (this, undo) = (this.clone(), undo.clone());
            // (the tracker is leased while it runs a notice button)
            cx.defer(move |cx| drop(this.update(cx, |this, cx| this.undo_discard(undo, cx).detach())));
        });
        button.with_tooltip("Bring back what was discarded")
    }

    /// "Undo" in the status row. The engine writes nothing over what came after the discard.
    fn undo_discard(&mut self, undo: Rc<Undoable>, cx: &mut Context<Self>) -> Task<bool> {
        if let Some(reason) = self.refused_now(&undo.session, cx) {
            self.offer_undo(reason.to_string(), undo, cx);
            return Task::ready(false);
        }
        // the files that come back are selected, in the list they were discarded from
        let section = undo.question.section;
        let back: HashSet<String> = undo.question.files.iter().map(|change| change.path.clone()).collect();
        let selection = self.changes.read(cx).selection().clone();
        let select: AfterWrite = Box::new(move |unstaged, staged| {
            let list = if section == ChangeSection::Staged { staged } else { unstaged };
            let found: Vec<Arc<FileItem>> = list.iter().filter(|item| back.contains(&item.path)).cloned().collect();
            match found.first().cloned() {
                Some(first) => ChangeSelection::new(section, found, Some(first)),
                None => ChangeSelection::restore(&selection, unstaged, staged),
            }
        });
        let (discarded, stopped_halfway) = (undo.discarded.clone(), Arc::new(AtomicBool::new(false)));
        let halfway = stopped_halfway.clone();
        let write = self.write(
            &undo.session,
            "Bringing back what was discarded…".to_string(),
            None,
            move |git, location| {
                let done = git.undo_discard(&location, &discarded, None, &Cancel::new());
                let is_partial = done.as_ref().is_err_and(|error| partial_write(error).is_some());
                halfway.store(is_partial, Ordering::Relaxed);
                done
            },
            Some(select),
            cx,
        );
        cx.spawn(async move |this, cx| match write.await {
            Some(notices) => {
                let said = with_notices(undo.question.undone(), &notices);
                this.update(cx, |this, cx| this.show_notice(said, cx)).is_ok()
            }
            // (the error says what is in the way: once that is gone, the next try has its button beside it)
            None if !stopped_halfway.load(Ordering::Relaxed) => {
                this.update(cx, |this, cx| {
                    let button = Self::undo_button(undo, cx);
                    this.operations.update(cx, |tracker, cx| tracker.offer(button, cx));
                })
                .ok();
                false
            }
            None => false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(path: &str, index: char, worktree: char) -> Change {
        Change {
            path: path.into(),
            old_path: None,
            index_code: index,
            worktree_code: worktree,
            is_untracked: index == '?',
            is_unmerged: false,
            is_submodule: false,
            changed_inside: false,
            commit_moved: false,
            head_object: None,
            index_object: None,
        }
    }

    fn question(section: ChangeSection, changes: &[(&str, char, char)]) -> Question {
        Question {
            section,
            files: changes.iter().map(|(path, index, worktree)| change(path, *index, *worktree)).collect(),
            both_go: false,
        }
    }

    #[test]
    fn new_files_are_deleted_and_the_question_says_so() {
        let one = question(ChangeSection::Unstaged, &[("docs/notes.txt", '?', '?')]);
        assert_eq!(
            (one.label().as_str(), one.title().as_str(), one.button()),
            ("Delete file…", "Delete notes.txt?", "Delete")
        );
        assert_eq!(
            one.message(None),
            "Git does not track the file. A copy is kept in the stash list, and Undo brings it back."
        );
        assert_eq!((one.target().as_ref(), one.stash_message().as_str()), ("docs/notes.txt", "Discarded: notes.txt"));
        assert_eq!((one.done(&[]).as_str(), one.undone().as_str()), ("Deleted notes.txt", "Brought back notes.txt"));
        assert_eq!(one.done(&["docs/notes.txt".to_string()]), "Nothing was deleted");
        let refused = anyhow::anyhow!("fatal: docs/notes.txt changed since it was read; nothing was changed");
        // a refusal says only why: what the action would have done is not said beside it
        assert_eq!(reason_of(&refused), "docs/notes.txt changed since it was read; nothing was changed.");
        let added = question(ChangeSection::Staged, &[("a", 'A', '.'), ("b", 'A', 'M'), ("c", 'A', '.')]);
        assert_eq!((added.label().as_str(), added.title().as_str()), ("Delete 3 files…", "Delete 3 files?"));
        assert_eq!(added.stash_message(), "Discarded: a and 2 more");
        assert!(added.message(None).starts_with("These files are not in the last commit. A copy"));
        assert_eq!(added.done(&[]), "Deleted 3 files");
        assert_eq!(added.done(&["a".to_string(), "c".to_string()]), "Deleted b");
    }

    #[test]
    fn changes_go_back_to_what_the_list_compares_with() {
        let plain = question(ChangeSection::Unstaged, &[("src/main.rs", '.', 'M')]);
        assert_eq!(
            (plain.label().as_str(), plain.title().as_str(), plain.button()),
            ("Discard changes…", "Discard the changes in main.rs?", "Discard")
        );
        assert!(plain.message(None).starts_with("It goes back to the last commit."));
        // (staged as new and changed again: from the Unstaged list it goes back to what is staged, and stays)
        let staged_too = question(ChangeSection::Unstaged, &[("a", 'A', 'M'), ("b", 'M', 'D')]);
        assert!(staged_too.message(None).starts_with("They go back to what is staged."));
        assert_eq!(staged_too.label(), "Discard changes…");
        let some = question(ChangeSection::Unstaged, &[("a", '.', 'M'), ("b", 'M', 'M')]);
        assert!(some.message(None).starts_with("They go back to what is staged, or to the last commit"));
        let both = question(ChangeSection::Staged, &[("a", 'M', 'M')]);
        assert_eq!(
            both.message(None),
            "It goes back to the last commit. The staged changes and those that are not staged both go. A copy is kept \
             in the stash list, and Undo brings it back."
        );
        let mixed = question(ChangeSection::Unstaged, &[("a", '.', 'M'), ("b", '.', 'D'), ("c", '?', '?')]);
        assert_eq!(mixed.title(), "Discard the changes in 2 files and delete 1 new file?");
        assert_eq!(mixed.done(&[]), "Discarded the changes in 2 files and deleted 1 new file");
        assert_eq!(mixed.done(&["a".to_string(), "c".to_string()]), "Discarded the changes in b");
        assert_eq!(mixed.done(&["a".to_string(), "b".to_string(), "c".to_string()]), "Nothing was discarded");
        assert!(mixed.message(None).contains("Git does not track the new file."));
    }

    #[test]
    fn a_renamed_file_goes_back_under_its_old_name() {
        let mut renamed = question(ChangeSection::Staged, &[("b", 'R', '.'), ("c", 'M', '.')]);
        renamed.files[0].old_path = Some("docs/a".into());
        assert!(
            renamed
                .message(None)
                .starts_with("They go back to the last commit, the renamed ones under their old names. A copy")
        );
        assert_eq!(renamed.done(&["docs/a".to_string()]), "Discarded the changes in c");
        renamed.files.truncate(1);
        assert!(renamed.message(None).starts_with("It goes back to the last commit, as docs/a. A copy"));
        // (staged from the Unstaged list: the name stays)
        renamed.section = ChangeSection::Unstaged;
        renamed.files[0].worktree_code = 'M';
        assert!(renamed.message(None).starts_with("It goes back to what is staged. A copy"));
    }

    #[test]
    fn a_question_without_a_copy_says_that_nothing_brings_it_back() {
        let one = question(ChangeSection::Unstaged, &[("big.bin", '?', '?')]);
        assert_eq!(
            one.message(Some(CannotKeep::TooLarge)),
            "Git does not track the file. This can't be undone: the new file is too large to keep a copy."
        );
        assert_eq!(
            one.message(Some(CannotKeep::NoCommit)),
            "The file is not in any commit. This can't be undone: the repository has no commit yet, so no copy can be \
             kept."
        );
        let mixed =
            question(ChangeSection::Unstaged, &[("big.bin", '?', '?'), ("big2.bin", '?', '?'), ("a", '.', 'M')]);
        assert!(mixed.message(Some(CannotKeep::TooLarge)).ends_with(
            "This can't be undone: the new files are too large to keep a copy. Choose the others alone to keep a copy of \
             them."
        ));
    }

    #[test]
    fn a_file_that_was_left_is_not_said_to_be_gone() {
        let two = question(ChangeSection::Unstaged, &[("a", '?', '?'), ("b", '?', '?')]);
        let notice = ["b was saved again while discarding, and that file stays".to_string()];
        let said = |left: &[String], notices: &[String]| with_notices(two.done(left), notices);
        assert_eq!(said(&[], &[]), "Deleted 2 files");
        assert_eq!(said(&["b".into()], &notice), format!("Deleted a · {}", notice[0]));
        assert_eq!(said(&["a".into(), "b".into()], &notice), format!("Nothing was deleted · {}", notice[0]));
    }

    #[test]
    fn a_long_choice_is_named_in_part() {
        let paths: Vec<String> = (0..17).map(|at| format!("f{at}")).collect();
        let changes: Vec<(&str, char, char)> = paths.iter().map(|path| (path.as_str(), '.', 'M')).collect();
        let many = question(ChangeSection::Unstaged, &changes);
        assert_eq!(many.target().as_ref(), "f0\nf1\nf2\nf3\nf4\nand 12 more");
        assert_eq!(many.title(), "Discard the changes in 17 files?");
        // what is deleted comes first, and is marked where others only go back
        let mut mixed = many;
        for at in [11, 16] {
            (mixed.files[at].is_untracked, mixed.files[at].index_code) = (true, '?');
        }
        assert_eq!(mixed.target().as_ref(), "f11 (will be deleted)\nf16 (will be deleted)\nf0\nf1\nf2\nand 12 more");
        assert_eq!(mixed.refused_target().as_ref(), "f0\nf1\nf2\nf3\nf4\nand 12 more");
        for change in &mut mixed.files[8..] {
            (change.is_untracked, change.index_code) = (true, '?');
        }
        assert!(mixed.target().ends_with("f12 (will be deleted)\nand 12 more, 4 of them will be deleted"));
        mixed.files.drain(..8);
        assert_eq!(mixed.target().as_ref(), "f8\nf9\nf10\nf11\nf12\nand 4 more");
    }
}
