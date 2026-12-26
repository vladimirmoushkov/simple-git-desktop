//! Abort of a merge in progress: the dialog that says what would be lost, then the write (`docs/ABORT-MERGE.md`).
//! The C# edition has none: there a merge is finished in a terminal.

use std::rc::Rc;

use gpui::{App, AppContext as _, Context, Entity, EventEmitter, SharedString, Task, WeakEntity};
use sgd_core::{MERGE_IN_PROGRESS, MergeToAbort, Progress, WriteKind};

use super::{WorkspaceController, WorkspaceSession};
use crate::commands::{CommandHandler, CommandRegistry, merge_commands as ids};
use crate::dialogs::{DialogEvent, DialogModel, DialogService, DialogState};
use crate::header::{CHECKOUT_CHANGED, noted};
use crate::operations::{GitOperationProgress, OperationError, OperationOptions, OperationTracker};
use crate::settings::PathKeys;

/// How the engine starts its refusal when there is more to lose than the person agreed to (`abort.rs`).
const MORE_WOULD_BE_LOST: &str = "error: more would be lost than you confirmed";
/// And its refusal when the merge is no longer the one that was counted.
const NOT_AS_SHOWN: &str = "error: the merge in progress is not as it was when it was shown";
const MORE_TO_LOSE: &str = "There is more to lose than before. Nothing was changed.";
const CHANGED_SINCE: &str = "The merge changed since it was shown. Nothing was changed.";
const COUNTING: &str = "Counting what would be lost…";

/// What aborting would lose, as far as it is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeLoss {
    Counting,
    /// It could not be counted: why.
    Failed(String),
    /// The paths, none when nothing is lost.
    Counted(Rc<[SharedString]>),
}

/// "Abort merge". It opens at once; the count runs behind it, and the action waits for it.
pub struct AbortMergeDialog {
    state: DialogState,
    loss: MergeLoss,
    /// The merge as it was counted: the abort is of this one or of nothing.
    seen: Option<MergeToAbort>,
}

impl AbortMergeDialog {
    pub fn new() -> Self {
        let mut state = DialogState::new("Abort merge");
        state.primary_text = "Abort merge".into();
        state.destructive = true;
        state.width = 520.0;
        Self { state, loss: MergeLoss::Counting, seen: None }
    }

    pub fn loss(&self) -> &MergeLoss {
        &self.loss
    }

    /// The paths the dialog names: all of them, also those one has to scroll to.
    pub fn paths(&self) -> Rc<[SharedString]> {
        match &self.loss {
            MergeLoss::Counted(paths) => paths.clone(),
            _ => Rc::from([]),
        }
    }

    pub fn message(&self) -> String {
        match &self.loss {
            MergeLoss::Counting => COUNTING.to_string(),
            MergeLoss::Failed(reason) => {
                format!("What would be lost could not be counted, so the merge is not aborted from here. {reason}")
            }
            MergeLoss::Counted(paths) if paths.is_empty() => {
                "The files go back to how they were before the merge. Changes you had not staged stay.".to_string()
            }
            MergeLoss::Counted(_) => "These files have changes that would be lost for good:".to_string(),
        }
    }

    fn set_loss(&mut self, loss: MergeLoss, cx: &mut Context<Self>) {
        if matches!(&loss, MergeLoss::Counted(paths) if !paths.is_empty()) {
            self.state.primary_text = "Abort and lose these changes".into();
        }
        self.loss = loss;
        cx.notify();
    }
}

impl Default for AbortMergeDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl EventEmitter<DialogEvent> for AbortMergeDialog {}

impl DialogModel for AbortMergeDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, _cx: &App) -> bool {
        !self.state.is_busy() && matches!(self.loss, MergeLoss::Counted(_))
    }
}

/// How the write ended once the tracker is done with it.
enum Outcome {
    Aborted(Vec<String>),
    /// Refused, nothing changed: the question is asked again, and says why.
    AskAgain(&'static str),
}

/// The "Abort…" of a merge in progress.
pub struct MergeActions {
    workspace: Entity<WorkspaceController>,
    operations: Entity<OperationTracker>,
    commands: Entity<CommandRegistry>,
    dialogs: Entity<DialogService>,
}

impl MergeActions {
    pub fn new(
        workspace: Entity<WorkspaceController>,
        operations: Entity<OperationTracker>,
        commands: Entity<CommandRegistry>,
        dialogs: Entity<DialogService>,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = Self { workspace, operations, commands, dialogs };
        this.attach(cx);
        this
    }

    /// Whether the open checkout has a merge in progress.
    pub fn is_merging(workspace: &WorkspaceController) -> bool {
        workspace.session().is_some_and(|session| {
            session.status.operation.as_deref() == Some(MERGE_IN_PROGRESS) && !session.location.is_bare
        })
    }

    /// Why Abort is disabled, or `None`.
    pub fn abort_blocked(workspace: &WorkspaceController) -> Option<String> {
        if Self::is_merging(workspace) {
            workspace.write_blocked(WriteKind::AbortMerge)
        } else {
            Some("No merge is in progress".to_string())
        }
    }

    /// Asks, then aborts.
    pub fn abort(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(()) };
        if Self::abort_blocked(self.workspace.read(cx)).is_some() || self.operations.read(cx).is_writing() {
            return Task::ready(());
        }
        self.ask(session, None, cx)
    }

    /// `again`: why the last abort was refused.
    fn ask(&mut self, session: Rc<WorkspaceSession>, again: Option<&'static str>, cx: &mut Context<Self>) -> Task<()> {
        let dialog = cx.new(|_| AbortMergeDialog::new());
        dialog.update(cx, |dialog, cx| {
            if let Some(why) = again {
                dialog.state.error = Some(why.into());
            }
            let (git, location) = (session.git.clone(), session.location.clone());
            let _handled = dialog.load_behind(
                // (the message says it is counting; no second line of it in the footer)
                "",
                move |_| async move { git.merge_to_abort(&location) },
                |dialog, seen, cx| {
                    let paths = seen.lost.iter().cloned().map(SharedString::from).collect();
                    dialog.seen = Some(seen);
                    dialog.set_loss(MergeLoss::Counted(paths), cx);
                },
                |dialog, error, cx| {
                    let reason = OperationError::from_error(&error, None).summary;
                    dialog.set_loss(MergeLoss::Failed(reason), cx);
                },
                cx,
            );
        });
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        cx.spawn(async move |this, cx| {
            if !shown.await {
                return;
            }
            let Some(seen) = dialog.read_with(cx, |dialog, _| dialog.seen.clone()) else { return };
            let Ok(Some(run)) = this.update(cx, |this, cx| this.run(&session, seen, cx)) else { return };
            let outcome = run.await;
            let next = this.update(cx, |this, cx| {
                this.workspace.update(cx, |workspace, cx| workspace.refresh(true, cx));
                match outcome {
                    Some(Outcome::Aborted(notes)) => {
                        let notice = match notes.is_empty() {
                            true => SharedString::from("Merge aborted"),
                            false => SharedString::from(noted("Merge aborted", &notes)),
                        };
                        this.operations.update(cx, |tracker, cx| tracker.show_notice(Some(notice), Vec::new(), cx));
                        None
                    }
                    Some(Outcome::AskAgain(why)) => Some(this.ask(session, Some(why), cx)),
                    _ => None,
                }
            });
            if let Ok(Some(next)) = next {
                next.await;
            }
        })
    }

    /// The write, if the same checkout is still open, nothing else writes and the merge is still there.
    fn run(
        &mut self,
        asked: &WorkspaceSession,
        seen: MergeToAbort,
        cx: &mut Context<Self>,
    ) -> Option<Task<Option<Outcome>>> {
        let workspace = self.workspace.read(cx);
        let current = workspace
            .session()
            .filter(|current| PathKeys::same(Some(&current.checkout_path()), Some(&asked.checkout_path())));
        let current = current
            .filter(|_| !self.operations.read(cx).is_writing() && Self::abort_blocked(workspace).is_none())
            .cloned();
        let Some(current) = current else {
            let notice = Some(SharedString::from(CHECKOUT_CHANGED));
            self.operations.update(cx, |tracker, cx| tracker.show_notice(notice, Vec::new(), cx));
            return None;
        };
        let (git, location) = (current.git.clone(), current.location.clone());
        let clock = workspace.clock().clone();
        let text = "Aborting the merge…";
        Some(OperationTracker::run(
            &self.operations,
            text,
            OperationOptions::UNCANCELLABLE_WRITE,
            // (no success text of the tracker's: a refusal that asks again also ends the operation well)
            None,
            cx,
            move |handle| async move {
                let progress =
                    GitOperationProgress::new(&*clock, handle.clone(), text.trim_end_matches('…'), true, false, None);
                let report = |value: Progress| progress.report(value);
                match git.abort_merge_as_seen(&location, &seen, Some(&report), handle.cancel()) {
                    Ok(notes) => Ok(Outcome::Aborted(notes)),
                    Err(error) if error.to_string().starts_with(MORE_WOULD_BE_LOST) => {
                        Ok(Outcome::AskAgain(MORE_TO_LOSE))
                    }
                    Err(error) if error.to_string().starts_with(NOT_AS_SHOWN) => Ok(Outcome::AskAgain(CHANGED_SINCE)),
                    Err(error) => {
                        // (said only after a Cancel, which the engine hears only before it changes anything)
                        handle.say_when_cancelled("Abort cancelled. Nothing was changed.");
                        Err(error)
                    }
                }
            },
        ))
    }

    fn attach(&self, cx: &mut Context<Self>) {
        let actions: WeakEntity<Self> = cx.weak_entity();
        let (when, reason) = (self.workspace.clone(), self.workspace.clone());
        let handler = CommandHandler::new(move |_, cx| {
            actions.update(cx, |this, cx| this.abort(cx).detach()).ok();
        })
        .when(move |cx| Self::abort_blocked(when.read(cx)).is_none())
        .disabled_reason(move |cx| Self::abort_blocked(reason.read(cx)));
        self.commands.update(cx, |commands, cx| commands.set_handler(ids::ABORT, handler, cx));
    }
}
