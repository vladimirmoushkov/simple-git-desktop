//! The banner of a merge that was interrupted before it was recorded as in progress (`Git::interrupted_merge`), and what
//! its buttons do. The C# edition has none: Git leaves no note of such a merge.
//!
//! The state is read behind every refresh, off the UI thread; without a note that is one look for a file. A question
//! reads it again as it opens, and the write compares what was shown under its lock and refuses anything else.

use std::rc::Rc;

use gpui::{AppContext as _, Context, Entity, SharedString, Subscription, Task};
use sgd_core::{InterruptedMerge, InterruptedMergeState, WriteKind, interrupted_merge_changed};

use super::{WorkspaceController, WorkspaceEvent, WorkspaceSession};
use crate::commands::repository_commands;
use crate::dialogs::{ConfirmationDialog, DialogModel as _, DialogService};
use crate::header::CHECKOUT_CHANGED;
use crate::operations::{OperationError, OperationOptions, OperationTracker};
use crate::settings::PathKeys;
use crate::shell::TitleBarViewModel;

const CHANGED_SINCE: &str = "The interrupted merge changed since it was shown. Nothing was changed.";
const READING: &str = "Reading the merge again…";

/// What a button of the banner asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptedMergeAction {
    /// Put it back in progress.
    Continue,
    /// Drop the note of a merge that could still be continued.
    Forget,
    /// Run the ordinary merge command.
    MergeAgain,
    /// Drop the note of a merge there is nothing to continue of.
    Dismiss,
}

impl InterruptedMergeAction {
    pub fn text(self) -> &'static str {
        match self {
            Self::Continue => "Continue merge",
            Self::Forget => "Forget…",
            Self::MergeAgain => "Merge again",
            Self::Dismiss => "Dismiss",
        }
    }

    /// The buttons of a state, left to right.
    pub fn of(state: &InterruptedMergeState) -> &'static [Self] {
        match state {
            InterruptedMergeState::Restorable | InterruptedMergeState::IndexChanged => &[Self::Continue, Self::Forget],
            InterruptedMergeState::CommittedAlone { .. } => &[Self::MergeAgain, Self::Dismiss],
            InterruptedMergeState::NothingToRestore { .. } | InterruptedMergeState::Unreadable => &[Self::Dismiss],
        }
    }
}

/// What the banner says.
pub fn interrupted_merge_text(merge: &InterruptedMerge) -> String {
    let source = &merge.source;
    let text = match &merge.state {
        InterruptedMergeState::Restorable => {
            format!("The merge of {source} was interrupted. If you commit now, {source} won't count as merged.")
        }
        InterruptedMergeState::IndexChanged => {
            format!("The merge of {source} was interrupted, and the staged changes are different since then.")
        }
        InterruptedMergeState::CommittedAlone { commit } => {
            let id = commit.get(..8).unwrap_or(commit);
            format!("The changes of {source} were committed as {id}, but {source} doesn't count as merged.")
        }
        InterruptedMergeState::NothingToRestore { files } => match files.as_slice() {
            [] => format!("The merge of {source} was interrupted. None of its changes are left in the files."),
            [only] => format!("The merge of {source} was interrupted. Check this file: {only}."),
            [first, rest @ ..] => format!(
                "The merge of {source} was interrupted. Check these files: {first} and {} more.",
                super::group(rest.len())
            ),
        },
        InterruptedMergeState::Unreadable => {
            "A note about an interrupted merge can't be read. Check your changes before you commit.".to_string()
        }
    };
    match &merge.elsewhere {
        Some(computer) => format!("{} {text}", elsewhere_text(computer)),
        None => text,
    }
}

fn elsewhere_text(computer: &str) -> String {
    format!("This merge was started on {computer} and may still be running there.")
}

/// The question before `action`; None when it runs without one.
fn question(action: InterruptedMergeAction, merge: &InterruptedMerge) -> Option<String> {
    use InterruptedMergeAction as Action;
    let source = &merge.source;
    let elsewhere = merge.elsewhere.as_deref().map(elsewhere_text);
    let text = match action {
        Action::Continue if merge.state == InterruptedMergeState::IndexChanged => format!(
            "Continue the merge of {source}? Your staged changes stay as they are now and become part of the merge. \
             Check them before you commit."
        ),
        Action::Continue if elsewhere.is_some() => format!("Continue the merge of {source}?"),
        Action::Forget => format!(
            "Forget the merge of {source}? No file changes. If you commit then, {source} won't count as merged."
        ),
        Action::Dismiss if elsewhere.is_some() => {
            format!("Dismiss the note of the merge of {source}? No file changes.")
        }
        _ => return None,
    };
    Some(match elsewhere {
        Some(first) => format!("{first} {text}"),
        None => text,
    })
}

pub struct InterruptedMergeBanner {
    workspace: Entity<WorkspaceController>,
    operations: Entity<OperationTracker>,
    dialogs: Entity<DialogService>,
    title: Entity<TitleBarViewModel>,
    /// The merge as last read, with the checkout it was read in.
    shown: Option<(Rc<WorkspaceSession>, InterruptedMerge)>,
    seen: Option<Rc<WorkspaceSession>>,
    /// The last read's failure, so that it is said once.
    failed: Option<String>,
    generation: u64,
    read_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl InterruptedMergeBanner {
    pub fn new(
        workspace: Entity<WorkspaceController>,
        operations: Entity<OperationTracker>,
        dialogs: Entity<DialogService>,
        title: Entity<TitleBarViewModel>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.subscribe(&workspace, |this, _, event: &WorkspaceEvent, cx| {
                if matches!(event, WorkspaceEvent::Opened | WorkspaceEvent::Refreshed { .. }) {
                    this.session_changed(cx);
                }
            }),
            // A close has no event, only a notification (the session is gone).
            cx.observe(&workspace, |this, _, cx| this.session_changed(cx)),
            cx.observe(&operations, |_, _, cx| cx.notify()),
        ];
        let mut banner = Self {
            workspace,
            operations,
            dialogs,
            title,
            shown: None,
            seen: None,
            failed: None,
            generation: 0,
            read_task: None,
            _subscriptions: subscriptions,
        };
        banner.session_changed(cx);
        banner
    }

    /// The interrupted merge of the open checkout, as last read.
    pub fn merge(&self) -> Option<&InterruptedMerge> {
        self.shown.as_ref().map(|(_, merge)| merge)
    }

    /// Why the button of `action` is disabled, or None.
    pub fn blocked(&self, action: InterruptedMergeAction, cx: &gpui::App) -> Option<String> {
        let (session, _) = self.shown.as_ref()?;
        if action == InterruptedMergeAction::MergeAgain {
            let gates = self.title.read(cx).actions()?.read(cx).gates();
            return (!gates.can_run(repository_commands::MERGE_BRANCH, None, cx))
                .then(|| gates.blocked_reason(repository_commands::MERGE_BRANCH, cx))
                .map(|reason| reason.unwrap_or_else(|| "Merging is not possible now".to_string()));
        }
        session.write_blocked(WriteKind::Merge).or_else(|| {
            self.operations.read(cx).is_writing().then(|| "Wait for the running Git operation to finish".to_string())
        })
    }

    fn session_changed(&mut self, cx: &mut Context<Self>) {
        let session = self.workspace.read(cx).session().cloned();
        let same = match (&self.seen, &session) {
            (Some(seen), Some(session)) => Rc::ptr_eq(seen, session),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.seen = session;
            self.read(cx);
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let session = self.seen.clone().filter(|session| !session.location.is_bare);
        // Another checkout: what was shown is not about it.
        let other = self.shown.as_ref().is_some_and(|(shown, _)| {
            session.as_ref().is_none_or(|now| !PathKeys::same(Some(&now.checkout_path()), Some(&shown.checkout_path())))
        });
        if other {
            self.shown = None;
            cx.notify();
        }
        let Some(session) = session else {
            self.read_task = None;
            return;
        };
        let (git, location) = (session.git.clone(), session.location.clone());
        self.read_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(crate::threading::guarded_read(async move { git.interrupted_merge(&location) }))
                .await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                let failed = result.as_ref().err().map(|error| error.to_string());
                if let Some(reason) = failed.as_ref().filter(|_| this.failed != failed) {
                    let error = OperationError::from_text(reason, Some("Read the interrupted merge"));
                    this.operations.update(cx, |tracker, cx| tracker.report_error(error, cx));
                }
                this.failed = failed;
                let shown = result.ok().flatten().map(|merge| (session, merge));
                let changed = this.shown.as_ref().map(|(_, merge)| merge) != shown.as_ref().map(|(_, merge)| merge);
                // (the checkout's session is renewed even when the merge reads the same)
                this.shown = shown;
                if changed {
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// A button of the banner.
    pub fn press(&mut self, action: InterruptedMergeAction, cx: &mut Context<Self>) -> Task<()> {
        let Some((session, merge)) = self.shown.clone() else { return Task::ready(()) };
        if self.blocked(action, cx).is_some() || !InterruptedMergeAction::of(&merge.state).contains(&action) {
            return Task::ready(());
        }
        if action == InterruptedMergeAction::MergeAgain {
            if let Some(actions) = self.title.read(cx).actions().cloned() {
                actions.update(cx, |actions, cx| actions.merge_named(merge.source, cx));
            }
            return Task::ready(());
        }
        match question(action, &merge) {
            Some(_) => self.ask(session, action, merge, None, cx),
            None => {
                let write = self.run(&session, action, merge, cx);
                self.after(session, action, write, false, cx)
            }
        }
    }

    /// Asks about the merge as it is now. `before`: what the banner or the last question showed; `again`: why the last
    /// write was refused.
    fn ask(
        &mut self,
        session: Rc<WorkspaceSession>,
        action: InterruptedMergeAction,
        before: InterruptedMerge,
        again: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let elsewhere = before.elsewhere.is_some();
        let (title, primary) = match action {
            InterruptedMergeAction::Continue => ("Continue merge", "Continue merge"),
            InterruptedMergeAction::Forget => ("Forget merge", "Forget merge"),
            _ => ("Dismiss the note", "Dismiss"),
        };
        let seen: Rc<std::cell::RefCell<Option<InterruptedMerge>>> = Rc::default();
        let dialog = cx.new(|_| {
            let forgets = action != InterruptedMergeAction::Continue;
            let mut dialog = ConfirmationDialog::new(title, READING, None, primary, forgets);
            dialog.waiting = true;
            dialog.dialog_mut().initial_focus_cancel = elsewhere;
            dialog.dialog_mut().error = again.map(str::to_string);
            dialog
        });
        dialog.update(cx, |dialog, cx| {
            let (git, location) = (session.git.clone(), session.location.clone());
            let read = seen.clone();
            let _handled = dialog.load_behind(
                "",
                move |_| async move { git.interrupted_merge(&location) },
                move |dialog, now, cx| {
                    // (asked whatever the state now is, as long as the action is still one of its buttons; a question
                    // that is no longer needed, Continue of a merge that can simply be continued, keeps its words)
                    let now = now.filter(|now| InterruptedMergeAction::of(&now.state).contains(&action));
                    match now {
                        Some(now) => {
                            dialog.message = question(action, &now)
                                .unwrap_or_else(|| format!("Continue the merge of {}?", now.source))
                                .into();
                            *read.borrow_mut() = Some(now);
                            dialog.waiting = false;
                        }
                        None => dialog.message = CHANGED_SINCE.into(),
                    }
                    cx.notify();
                },
                |dialog, error, cx| {
                    dialog.message = OperationError::from_error(&error, None).summary.into();
                    cx.notify();
                },
                cx,
            );
        });
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog, cx));
        cx.spawn(async move |this, cx| {
            let accepted = shown.await;
            let Some(now) = seen.borrow_mut().take().filter(|_| accepted) else {
                // (what the question found may differ from the banner)
                this.update(cx, |this, cx| this.read(cx)).ok();
                return;
            };
            let next = this.update(cx, |this, cx| {
                let write = this.run(&session, action, now, cx);
                this.after(session, action, write, true, cx)
            });
            if let Ok(next) = next {
                next.await;
            }
        })
    }

    /// The write, if the same checkout is still open and nothing else writes. Its answer: false when the engine found
    /// the merge changed and left everything.
    fn run(
        &mut self,
        asked: &WorkspaceSession,
        action: InterruptedMergeAction,
        seen: InterruptedMerge,
        cx: &mut Context<Self>,
    ) -> Option<(Task<Option<bool>>, InterruptedMerge)> {
        let current = self
            .workspace
            .read(cx)
            .session()
            .filter(|current| PathKeys::same(Some(&current.checkout_path()), Some(&asked.checkout_path())))
            .filter(|_| !self.operations.read(cx).is_writing())
            .cloned();
        let Some(current) = current else {
            let notice = Some(SharedString::from(CHECKOUT_CHANGED));
            self.operations.update(cx, |tracker, cx| tracker.show_notice(notice, Vec::new(), cx));
            return None;
        };
        let (git, location) = (current.git.clone(), current.location.clone());
        let text = match action {
            InterruptedMergeAction::Continue => "Continuing the merge…",
            _ => "Forgetting the merge…",
        };
        let merge = seen.clone();
        let task = OperationTracker::run(
            &self.operations,
            text,
            OperationOptions::UNCANCELLABLE_WRITE,
            None,
            cx,
            move |_| async move {
                let result = match action {
                    InterruptedMergeAction::Continue => git.finish_interrupted_merge(&location, &seen),
                    _ => git.forget_interrupted_merge(&location, &seen),
                };
                match result {
                    Ok(()) => Ok(true),
                    Err(error) if interrupted_merge_changed(&error) => Ok(false),
                    Err(error) => Err(error),
                }
            },
        );
        Some((task, merge))
    }

    /// Reads the checkout and the merge again once the write is over, and says how it went.
    fn after(
        &mut self,
        session: Rc<WorkspaceSession>,
        action: InterruptedMergeAction,
        write: Option<(Task<Option<bool>>, InterruptedMerge)>,
        asked: bool,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let Some((write, merge)) = write else { return Task::ready(()) };
        cx.spawn(async move |this, cx| {
            let outcome = write.await;
            let next = this.update(cx, |this, cx| {
                this.workspace.update(cx, |workspace, cx| workspace.refresh(true, cx));
                let notice = match (outcome, action) {
                    (Some(true), InterruptedMergeAction::Continue) => {
                        format!("The merge of {} is in progress again", merge.source)
                    }
                    (Some(true), InterruptedMergeAction::Forget) => format!("Forgot the merge of {}", merge.source),
                    (Some(false), _) if asked => {
                        return Some(this.ask(session, action, merge, Some(CHANGED_SINCE), cx));
                    }
                    (Some(false), _) => CHANGED_SINCE.to_string(),
                    _ => return None,
                };
                let notice = Some(SharedString::from(notice));
                this.operations.update(cx, |tracker, cx| tracker.show_notice(notice, Vec::new(), cx));
                None
            });
            if let Ok(Some(next)) = next {
                next.await;
            }
        })
    }
}
