//! Port of `Workflow/StashActions.cs`.
//!
//! "Stash changes": an optional message and whether untracked files go too (they do by default). The subtitle names how
//! many files and where they come from. `StashActions` are the stash writes and their commands: stash the checkout's
//! changes, apply the open stash (keeping it, or deleting it after a clean apply) and delete it after a confirmation.
//! Each is one exclusive operation that must finish, followed by a background refresh that re-reads the changes and the
//! stash list. Stash, apply and delete are disabled during a merge, rebase, cherry-pick or revert and in a bare
//! repository, and say why. UI thread.
//!
//! Deviations: an entity; each action returns a GPUI `Task` of the C# `Task<bool>`, and a dialog opens in the same
//! frame as the action. Opening a stash and its files are `StashWorkflow`'s.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, AppContext as _, AsyncApp, Context, Entity, EventEmitter, SharedString, Subscription, Task, WeakEntity,
};
use sgd_core::{Cancel, Git, Progress, RepositoryLocation, StashApplyResult, StashEntry, StashPushResult, WriteKind};

use super::{
    AfterWrite, ChangeSelection, ChangesEvent, ChangesWorkflow, StashEvent, StashItem, StashWorkflow,
    WorkspaceController, WorkspaceSession, unknown_reason,
};
use crate::commands::{CommandHandler, CommandRegistry, stash_commands};
use crate::dialogs::{
    CheckField, ConfirmationDialog, DialogEvent, DialogModel, DialogService, DialogState, FieldId, Form, FormModel,
    TextField,
};
use crate::header::{BLOCKED_BY_WRITE, CHECKOUT_CHANGED, noted, short_notice};
use crate::operations::{
    Download, GitOperationProgress, OperationError, OperationHandle, OperationOptions, OperationTracker,
};
use crate::settings::PathKeys;
use crate::shell::TitleBarViewModel;
use crate::signin::run_asking;

/// What the status row says when the person ended an apply before it changed anything.
const APPLY_CANCELLED: &str = "Apply cancelled. Nothing was changed.";

/// C#: `StashDialog`.
pub struct StashDialog {
    state: DialogState,
    form: Form,
    message: FieldId,
    include_untracked: FieldId,
}

impl StashDialog {
    pub fn new(changed_files: usize, branch: Option<&str>) -> Self {
        let files = if changed_files == 1 {
            "1 changed file".to_string()
        } else {
            format!("{} changed files", super::group(changed_files))
        };
        let mut state = DialogState::new("Stash changes");
        state.subtitle = Some(
            match branch {
                Some(branch) => format!("{files} on {branch}"),
                None => format!("{files} on a detached HEAD"),
            }
            .into(),
        );
        state.primary_text = "Stash".into();
        let mut form = Form::new();
        let message = form.add(TextField::new("Message").placeholder("Describe the work in progress"));
        let include_untracked = form.add(CheckField::new("Include untracked files", true));
        Self { state, form, message, include_untracked }
    }

    /// The message field (the app's form view edits it through `dialogs::form::edit`).
    pub fn message(&self) -> FieldId {
        self.message
    }

    pub fn include_untracked(&self) -> FieldId {
        self.include_untracked
    }

    pub fn message_text(&self) -> &str {
        self.form.text(self.message)
    }

    pub fn is_untracked_included(&self) -> bool {
        self.form.is_checked(self.include_untracked)
    }
}

impl EventEmitter<DialogEvent> for StashDialog {}

impl DialogModel for StashDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, cx: &App) -> bool {
        self.form_can_accept(cx)
    }
}

impl FormModel for StashDialog {
    fn form(&self) -> &Form {
        &self.form
    }

    fn form_mut(&mut self) -> &mut Form {
        &mut self.form
    }
}

/// C#: `StashActions`.
pub struct StashActions {
    /// For the sign-in dialogs: the header's actions make their flow.
    title: WeakEntity<TitleBarViewModel>,
    workspace: Entity<WorkspaceController>,
    operations: Entity<OperationTracker>,
    changes: Entity<ChangesWorkflow>,
    stashes: Entity<StashWorkflow>,
    commands: Entity<CommandRegistry>,
    dialogs: Entity<DialogService>,
    _subscriptions: Vec<Subscription>,
}

const COMMANDS: [&str; 4] =
    [stash_commands::STASH, stash_commands::APPLY, stash_commands::APPLY_AND_DELETE, stash_commands::DELETE];

impl StashActions {
    pub fn new(
        workspace: Entity<WorkspaceController>,
        operations: Entity<OperationTracker>,
        commands: Entity<CommandRegistry>,
        dialogs: Entity<DialogService>,
        title: WeakEntity<TitleBarViewModel>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (changes, stashes) = {
            let controller = workspace.read(cx);
            (controller.changes().clone(), controller.stashes().clone())
        };
        let subscriptions = vec![
            cx.subscribe(&stashes, |this, _, _: &StashEvent, cx| this.refresh_commands(cx)),
            cx.subscribe(&changes, |this, _, event: &ChangesEvent, cx| {
                if *event == ChangesEvent::ListsApplied {
                    this.refresh_commands(cx);
                }
            }),
            cx.observe(&workspace, |this, _, cx| this.refresh_commands(cx)),
        ];
        let this =
            Self { title, workspace, operations, changes, stashes, commands, dialogs, _subscriptions: subscriptions };
        this.attach(cx);
        this
    }

    // ------------------------------------------------------------------ why a command is disabled

    /// Stash, apply and delete need a working checkout with no merge, rebase, cherry-pick or revert in progress.
    fn checkout_blocked(workspace: &WorkspaceController, write: WriteKind) -> Option<String> {
        match workspace.session() {
            None => Some("Open a repository first".into()),
            Some(session) if session.location.is_bare => Some("A bare repository has no working files".into()),
            Some(session) => session
                .write_blocked(write)
                .or_else(|| session.status.operation.as_ref().map(|operation| format!("{operation}. Finish it first"))),
        }
    }

    /// Why "Stash changes…" is disabled, or `None`.
    pub fn stash_blocked(&self, cx: &App) -> Option<String> {
        Self::stash_blocked_in(self.workspace.read(cx), self.changes.read(cx))
    }

    fn stash_blocked_in(workspace: &WorkspaceController, changes: &ChangesWorkflow) -> Option<String> {
        Self::checkout_blocked(workspace, WriteKind::Stash).or_else(|| {
            let session = workspace.session()?;
            if session.status.head.is_none() {
                Some("Commit once before stashing".into())
            } else if session.status.changes.is_empty() {
                // "No changes" must not be said of files the status could not read.
                Some(match unknown_reason(&session.status) {
                    Some(unknown) => format!("No changes are listed, but {unknown}"),
                    None => "No changes to stash".into(),
                })
            } else if changes.has_conflicts() {
                Some("Resolve the conflicts first".into())
            } else {
                None
            }
        })
    }

    /// Why Apply and "Apply and delete" are disabled, or `None`.
    pub fn apply_blocked(&self, cx: &App) -> Option<String> {
        Self::apply_blocked_in(self.workspace.read(cx), self.changes.read(cx), self.stashes.read(cx))
    }

    fn apply_blocked_in(
        workspace: &WorkspaceController,
        changes: &ChangesWorkflow,
        stashes: &StashWorkflow,
    ) -> Option<String> {
        Self::checkout_blocked(workspace, WriteKind::ApplyStash).or_else(|| {
            if stashes.shown().is_none() {
                Some("Open a stash".into())
            } else if changes.has_conflicts() {
                Some("Resolve the conflicts in this checkout first".into())
            } else {
                None
            }
        })
    }

    /// Why Delete is disabled, or `None`.
    pub fn delete_blocked(&self, cx: &App) -> Option<String> {
        Self::delete_blocked_in(self.workspace.read(cx), self.stashes.read(cx))
    }

    fn delete_blocked_in(workspace: &WorkspaceController, stashes: &StashWorkflow) -> Option<String> {
        Self::checkout_blocked(workspace, WriteKind::DropStash)
            .or_else(|| stashes.shown().is_none().then(|| "Open a stash".to_string()))
    }

    fn attach(&self, cx: &mut Context<Self>) {
        let actions: WeakEntity<StashActions> = cx.weak_entity();
        let (workspace, changes, stashes) = (self.workspace.clone(), self.changes.clone(), self.stashes.clone());
        let mut handlers: Vec<(&str, CommandHandler)> = Vec::new();
        {
            let run = actions.clone();
            let (when, reason) = ((workspace.clone(), changes.clone()), (workspace.clone(), changes.clone()));
            handlers.push((
                stash_commands::STASH,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |actions, cx| actions.stash(cx).detach()).ok();
                })
                .when(move |cx| Self::stash_blocked_in(when.0.read(cx), when.1.read(cx)).is_none())
                .disabled_reason(move |cx| Self::stash_blocked_in(reason.0.read(cx), reason.1.read(cx))),
            ));
        }
        for (id, drop) in [(stash_commands::APPLY, false), (stash_commands::APPLY_AND_DELETE, true)] {
            let run = actions.clone();
            let (when, reason) = (
                (workspace.clone(), changes.clone(), stashes.clone()),
                (workspace.clone(), changes.clone(), stashes.clone()),
            );
            handlers.push((
                id,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |actions, cx| actions.apply(drop, cx).detach()).ok();
                })
                .when(move |cx| Self::apply_blocked_in(when.0.read(cx), when.1.read(cx), when.2.read(cx)).is_none())
                .disabled_reason(move |cx| {
                    Self::apply_blocked_in(reason.0.read(cx), reason.1.read(cx), reason.2.read(cx))
                }),
            ));
        }
        {
            let run = actions.clone();
            let (when, reason) = ((workspace.clone(), stashes.clone()), (workspace.clone(), stashes.clone()));
            handlers.push((
                stash_commands::DELETE,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |actions, cx| actions.delete(cx).detach()).ok();
                })
                .when(move |cx| Self::delete_blocked_in(when.0.read(cx), when.1.read(cx)).is_none())
                .disabled_reason(move |cx| Self::delete_blocked_in(reason.0.read(cx), reason.1.read(cx))),
            ));
        }
        self.commands.update(cx, |commands, cx| {
            for (id, handler) in handlers {
                commands.set_handler(id, handler, cx);
            }
        });
    }

    fn refresh_commands(&self, cx: &mut Context<Self>) {
        self.commands.update(cx, |commands, cx| {
            for id in COMMANDS {
                commands.refresh(id, cx);
            }
        });
    }

    // ------------------------------------------------------------------ stash

    /// "Stash changes…": the dialog, then `git stash push`; the notice names the stash.
    pub fn stash(&mut self, cx: &mut Context<Self>) -> Task<bool> {
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(false) };
        if self.stash_blocked(cx).is_some() || self.operations.read(cx).is_writing() {
            return Task::ready(false);
        }
        let dialog = cx.new(|_| StashDialog::new(session.status.changes.len(), session.status.branch.as_deref()));
        let completion = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        cx.spawn(async move |this, cx| {
            let accepted = completion.await;
            let Ok(written) = this.update(cx, |this, cx| {
                if !accepted || !this.can_still_write(&session, cx) {
                    return None;
                }
                let (message, untracked) = {
                    let dialog = dialog.read(cx);
                    (dialog.message_text().trim().to_string(), dialog.is_untracked_included())
                };
                let work_message = message.clone();
                let clock = this.workspace.read(cx).clock().clone();
                let write = this.write(
                    &session,
                    "Stashing changes…".to_string(),
                    move |git, location, handle| {
                        let message = (!work_message.is_empty()).then_some(work_message.as_str());
                        let progress =
                            GitOperationProgress::new(&*clock, handle.clone(), "Stashing changes", false, false, None);
                        let report = |value: Progress| progress.report(value);
                        git.stash_with_progress(&location, message, untracked, Some(&report), handle.cancel())
                    },
                    None,
                    cx,
                );
                Some((message, write))
            }) else {
                return false;
            };
            let Some((message, write)) = written else { return false };
            let pushed: Option<StashPushResult> = write.await;
            let Some(pushed) = pushed else { return false };
            this.update(cx, |this, cx| {
                let done = if pushed.created {
                    format!(
                        "Stashed “{}”",
                        if message.is_empty() { StashItem::WORK_IN_PROGRESS } else { message.as_str() }
                    )
                } else {
                    "No local changes to save".to_string()
                };
                let notices = pushed.notices();
                this.show_notice(if notices.is_empty() { done } else { noted(&done, &notices) }, cx);
            })
            .ok();
            pushed.created
        })
    }

    // ------------------------------------------------------------------ apply

    /// Applies the open stash; with `drop` it is deleted after a clean apply. Back to Changes afterwards, where the
    /// applied files show (the first conflicted file is selected when there are conflicts).
    pub fn apply(&mut self, drop: bool, cx: &mut Context<Self>) -> Task<bool> {
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(false) };
        let Some(item) = self.stashes.read(cx).shown().cloned() else { return Task::ready(false) };
        if self.apply_blocked(cx).is_some() || self.operations.read(cx).is_writing() {
            return Task::ready(false);
        }
        let title = item.title.clone();
        let text =
            if drop { format!("Applying and deleting “{title}”…") } else { format!("Applying “{title}”…") };
        let select: AfterWrite = Box::new(|unstaged, staged| {
            ChangeSelection::single(
                unstaged.iter().find(|file| file.is_conflict()).or(unstaged.first()).or(staged.first()),
            )
        });
        let entry = item.entry.clone();
        let write = self.apply_asking(&session, text, entry, drop, select, cx);
        cx.spawn(async move |this, cx| {
            let result: Option<StashApplyResult> = write.await;
            let Some(result) = result else { return false };
            this.update(cx, |this, cx| {
                if this.same_checkout(&session, cx) {
                    this.stashes.update(cx, |stashes, cx| stashes.close(cx));
                }
                let short = Self::apply_short(&result);
                this.show_shortened(Self::apply_notice(&title, drop, &result), short, cx);
                true
            })
            .unwrap_or(false)
        })
    }

    /// The apply write. Large files that the stash needs come first, with Cancel on the row and the sign-in dialogs; the
    /// rest must finish. The refresh after it is that of [`Self::write`].
    fn apply_asking(
        &mut self,
        session: &Rc<WorkspaceSession>,
        text: String,
        entry: StashEntry,
        drop: bool,
        select_after: AfterWrite,
        cx: &mut Context<Self>,
    ) -> Task<Option<StashApplyResult>> {
        let tracker = self.operations.clone();
        let started = tracker.update(cx, |tracker, cx| {
            let started = tracker.start(text.clone(), OperationOptions::UNCANCELLABLE_WRITE, cx);
            if let Err(error) = &started {
                tracker.report_error(OperationError::from_error(error, Some(&text)), cx);
            }
            started
        });
        let Ok(handle) = started else { return Task::ready(None) };
        handle.enter_finishing(None);
        let flow = self
            .title
            .upgrade()
            .and_then(|title| title.read(cx).actions().cloned())
            .map(|actions| actions.read(cx).sign_in_flow(&session.git));
        let clock = self.workspace.read(cx).clock().clone();
        let (git, location) = (session.git.clone(), session.location.clone());
        let attempt = Arc::new(move |handle: OperationHandle| {
            handle.downloads_for(Some(Download::Stash));
            let progress =
                GitOperationProgress::new(&*clock, handle.clone(), text.trim_end_matches('…'), false, false, None);
            let report = |value: Progress| progress.report(value);
            let applied = git.apply_stash_with_progress(&location, &entry, drop, Some(&report), handle.cancel());
            if applied.is_err() {
                // said only after a Cancel, of the download or of a question
                handle.say_when_cancelled(APPLY_CANCELLED);
            }
            applied
        });
        let session = session.clone();
        cx.spawn(async move |this, cx| {
            let still_valid = {
                let (session, this) = (session.clone(), this.clone());
                move |cx: &mut AsyncApp| this.update(cx, |this, cx| this.same_checkout(&session, cx)).unwrap_or(false)
            };
            let asked = run_asking(flow, tracker, handle, None, &still_valid, attempt, cx).await;
            this.update(cx, |this, cx| {
                this.after_write(&session, asked.value.is_some().then_some(select_after), cx);
                if asked.checkout_changed {
                    this.show_notice(CHECKOUT_CHANGED.to_string(), cx);
                } else if let Some(warning) = asked.warning {
                    this.show_notice(warning, cx);
                }
            })
            .ok();
            asked.value
        })
    }

    /// The notice after an apply: applied (and deleted), with conflicts, and whether the staged state came back.
    /// Then what was written or left as it is outside a sparse checkout.
    pub fn apply_notice(title: &str, drop: bool, result: &StashApplyResult) -> String {
        let done = Self::applied(title, drop, result);
        if result.notices.is_empty() { done } else { noted(&done, &result.notices) }
    }

    /// What a row without room says in place of [`Self::apply_notice`].
    pub fn apply_short(result: &StashApplyResult) -> Option<SharedString> {
        let said = short_notice(result.conflicts.len(), 0, &result.notices)?;
        // (after conflicts the person has to know that nothing of the stash is gone)
        Some(if result.has_conflicts() { format!("{said} · stash kept").into() } else { said })
    }

    fn applied(title: &str, drop: bool, result: &StashApplyResult) -> String {
        let staged = if result.index_restored { "" } else { " (staged state not restored)" };
        if result.has_conflicts() {
            let files = if result.conflicts.len() == 1 {
                "1 file".to_string()
            } else {
                format!("{} files", super::group(result.conflicts.len()))
            };
            return format!("Applied with conflicts in {files} · the stash is kept{staged}");
        }
        if drop && !result.dropped {
            return format!("Applied “{title}” · the stash list changed, so the stash was kept{staged}");
        }
        if result.dropped {
            format!("Applied and deleted “{title}”{staged}")
        } else {
            format!("Applied “{title}”{staged}")
        }
    }

    // ------------------------------------------------------------------ delete

    /// Deletes the open stash after a confirmation naming it (Cancel is the default). Back to the list.
    pub fn delete(&mut self, cx: &mut Context<Self>) -> Task<bool> {
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(false) };
        let Some(item) = self.stashes.read(cx).shown().cloned() else { return Task::ready(false) };
        if self.delete_blocked(cx).is_some() || self.operations.read(cx).is_writing() {
            return Task::ready(false);
        }
        let dialog = cx.new(|_| Self::delete_confirmation(&item));
        let completion = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog, cx));
        cx.spawn(async move |this, cx| {
            let confirmed = completion.await;
            let Ok(written) = this.update(cx, |this, cx| {
                if !confirmed || !this.can_still_write(&session, cx) {
                    return None;
                }
                let shown = this.stashes.read(cx).shown().map(|shown| shown.entry.clone());
                let Some(target) = shown.filter(|target| target.id == item.entry.id) else {
                    this.show_notice(sgd_core::STASH_LIST_CHANGED.to_string(), cx);
                    return None;
                };
                Some(this.write(
                    &session,
                    "Deleting the stash…".to_string(),
                    move |git, location, _| git.drop_stash(&location, &target, &Cancel::new()),
                    None,
                    cx,
                ))
            }) else {
                return false;
            };
            let Some(write) = written else { return false };
            if write.await.is_none() {
                return false;
            }
            this.update(cx, |this, cx| {
                // Back to the list; the refresh that follows every write closes it if this was the last stash.
                if this.same_checkout(&session, cx) && this.stashes.read(cx).is_detail_shown() {
                    this.stashes.update(cx, |stashes, cx| stashes.back(cx));
                }
                this.show_notice("Stash deleted".to_string(), cx);
                true
            })
            .unwrap_or(false)
        })
    }

    /// "Delete this stash?" naming its message and branch; destructive, so Cancel is the default.
    pub fn delete_confirmation(item: &StashItem) -> ConfirmationDialog {
        ConfirmationDialog::new(
            "Delete this stash?",
            format!(
                "“{}” on {}.\nThis can't be undone.",
                item.title,
                item.entry.branch.as_deref().unwrap_or("a detached HEAD")
            ),
            None,
            "Delete",
            true,
        )
    }

    // ------------------------------------------------------------------ shared write path

    fn same_checkout(&self, before: &WorkspaceSession, cx: &App) -> bool {
        self.workspace
            .read(cx)
            .session()
            .is_some_and(|now| PathKeys::same(Some(&now.checkout_path()), Some(&before.checkout_path())))
    }

    /// After a dialog: the checkout must still be open and nothing may be writing; says why otherwise.
    fn can_still_write(&self, before: &WorkspaceSession, cx: &mut Context<Self>) -> bool {
        if !self.same_checkout(before, cx) {
            self.show_notice(CHECKOUT_CHANGED.to_string(), cx);
            return false;
        }
        if self.operations.read(cx).is_writing() {
            self.show_notice(BLOCKED_BY_WRITE.to_string(), cx);
            return false;
        }
        true
    }

    /// The refresh after a write, if its checkout is still open; `select_after` picks what the next list selects.
    fn after_write(&mut self, session: &WorkspaceSession, select_after: Option<AfterWrite>, cx: &mut Context<Self>) {
        if self.same_checkout(session, cx) {
            if let Some(select) = select_after {
                self.changes.update(cx, |changes, _| changes.expect_after_write(select));
            }
            self.workspace.update(cx, |workspace, cx| workspace.refresh(true, cx));
        }
    }

    /// One exclusive, uncancellable write through the tracker, then a background refresh (after failure too: a failed
    /// apply may have changed files), which re-reads the changes and the stash list and keeps an error or a notice.
    fn write<T: Send + 'static>(
        &mut self,
        session: &Rc<WorkspaceSession>,
        text: String,
        work: impl FnOnce(Git, RepositoryLocation, OperationHandle) -> anyhow::Result<T> + Send + 'static,
        select_after: Option<AfterWrite>,
        cx: &mut Context<Self>,
    ) -> Task<Option<T>> {
        let (git, location) = (session.git.clone(), session.location.clone());
        let session = session.clone();
        let run = OperationTracker::run(
            &self.operations,
            text,
            OperationOptions::UNCANCELLABLE_WRITE,
            None,
            cx,
            move |handle| {
                handle.enter_finishing(None);
                async move { work(git, location, handle) }
            },
        );
        cx.spawn(async move |this, cx| {
            let result = run.await;
            this.update(cx, |this, cx| {
                this.after_write(&session, select_after.filter(|_| result.is_some()), cx);
            })
            .ok();
            result
        })
    }

    fn show_shortened(&self, notice: String, short: Option<SharedString>, cx: &mut Context<Self>) {
        self.show_notice(notice.clone(), cx);
        if let Some(short) = short {
            self.operations.update(cx, |tracker, cx| tracker.shorten_notice(&notice, short, cx));
        }
    }

    fn show_notice(&self, notice: String, cx: &mut Context<Self>) {
        self.operations.update(cx, |tracker, cx| tracker.show_notice(Some(SharedString::from(notice)), Vec::new(), cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // C#: StashGitTests.Apply_notices_say_what_happened.
    #[test]
    fn apply_notices_say_what_happened() {
        let cases: [(bool, bool, &[&str], bool, &str); 6] = [
            (false, true, &[], false, "Applied “Fix it”"),
            (true, true, &[], true, "Applied and deleted “Fix it”"),
            (true, false, &[], true, "Applied and deleted “Fix it” (staged state not restored)"),
            (
                true,
                false,
                &["a.txt", "b.txt"],
                false,
                "Applied with conflicts in 2 files · the stash is kept (staged state not restored)",
            ),
            (false, true, &["a.txt"], false, "Applied with conflicts in 1 file · the stash is kept"),
            (true, true, &[], false, "Applied “Fix it” · the stash list changed, so the stash was kept"),
        ];
        for (drop, index_restored, conflicts, dropped, expected) in cases {
            let result = StashApplyResult {
                index_restored,
                conflicts: conflicts.iter().map(|path| path.to_string()).collect(),
                dropped,
                notices: Vec::new(),
            };
            assert_eq!(StashActions::apply_notice("Fix it", drop, &result), expected);
        }
        let result = StashApplyResult {
            index_restored: true,
            conflicts: Vec::new(),
            dropped: true,
            notices: vec!["'out/b.txt' stays".to_string()],
        };
        let text = "Applied and deleted “Fix it”. 'out/b.txt' stays.";
        assert_eq!(StashActions::apply_notice("Fix it", true, &result), text);
    }
}
