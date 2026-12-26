//! Port of `Header/HeaderActions.SwitchWithChanges.cs`: switching branches with uncommitted changes (stash and
//! switch, or bring the changes along). The dialog is `SwitchWithChangesDialog` (`header_dialogs.rs`).
//!
//! Deviation: the stash goes through `sgd_core::Git::stash` directly (the brief: `StashActions` is another port).

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::anyhow;
use gpui::{AppContext as _, Context, SharedString};
use sgd_core::{Cancel, Git, Progress, RepositoryLocation, StashApplyResult, StashEntry, StoppedSwitch};

use super::header_actions::{HeaderActions, parts};
use super::header_actions_branches::{noted, short_notice};
use super::header_actions_switch_downloads::CANCELLED_AND_BACK;
use super::header_dialogs::SwitchWithChangesDialog;
use crate::operations::{Download, NoticeAction, OperationError, OperationHandle, OperationOptions};
use crate::workflow::{StashActions, WorkspaceSession, finish_switch_text, stopped_switch_text};

/// The files a switch left as they were, each with its reason. They show as changed, and a commit of them would undo what
/// the branch says.
type Notes = Arc<Mutex<Vec<String>>>;

fn with_notes(done: String, left: &Notes) -> (String, Option<SharedString>) {
    let notes = std::mem::take(&mut *left.lock().expect("the notes are not poisoned"));
    let short = short_notice(0, 0, &notes);
    (if notes.is_empty() { done } else { noted(&done, &notes) }, short)
}

fn current_of(session: &WorkspaceSession) -> String {
    session.status.branch.clone().unwrap_or_else(|| "a detached HEAD".to_string())
}

impl HeaderActions {
    fn switch_noting(
        git: &Git,
        location: &RepositoryLocation,
        target: &str,
        left: &Notes,
        progress: &dyn Fn(Progress),
        cancel: &Cancel,
    ) -> anyhow::Result<()> {
        *left.lock().expect("the notes are not poisoned") =
            git.switch_noticing(location, target, Some(progress), cancel)?;
        Ok(())
    }

    /// The message of the stash "Stash and switch" makes.
    pub fn stash_message_before_switch(target: &str) -> String {
        format!("Before switching to {target}")
    }

    /// Git refused to switch because local changes or untracked files would be overwritten.
    pub fn would_be_overwritten(message: &str) -> bool {
        let message = message.to_lowercase();
        message.contains("would be overwritten by checkout") || message.contains("would be overwritten by switch")
    }

    /// The paths Git lists (tab-indented) under "would be overwritten".
    pub fn overwritten_files(message: &str) -> Vec<String> {
        let mut files: Vec<String> = Vec::new();
        for line in message.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
            if line.starts_with('\t') && !line.trim().is_empty() {
                let file = line.trim().to_string();
                if !files.contains(&file) {
                    files.push(file);
                }
            }
        }
        files
    }

    pub(super) fn switch_with_changes(
        &mut self,
        session: Rc<WorkspaceSession>,
        target: String,
        cx: &mut Context<Self>,
    ) {
        self.close_flyouts(cx);
        // (a switch that stopped halfway comes first: its files are nobody's changes)
        let (git, location) = parts(&session);
        let look = self.read_async("Reading the changes…", move |cancel| git.stopped_switch(&location, &cancel), cx);
        cx.spawn(async move |this, cx| {
            let Some(stopped) = look.await else { return };
            this.update(cx, |this, cx| {
                if !this.can_still_write(&session, cx) {
                    return;
                }
                match stopped {
                    None => this.ask_about_changes(session, target, cx),
                    Some(stopped) => this.ask_to_finish(session, stopped, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// In place of the question about the changes: some of them are the files of the branch the last switch was going to.
    fn ask_to_finish(&mut self, session: Rc<WorkspaceSession>, stopped: StoppedSwitch, cx: &mut Context<Self>) {
        let text = stopped_switch_text(&stopped);
        let Some(target) = stopped.target else {
            let error = OperationError::from_text(&text, Some("Switch branches"));
            self.operations.update(cx, |tracker, cx| tracker.report_error(error, cx));
            return;
        };
        let finish = finish_switch_text(&target);
        let message = format!(
            "{text} Finish it before you switch to another branch or stash, or go back with the button under the status \
             row. Your own changes stay."
        );
        let accepted = self
            .dialogs
            .update(cx, |dialogs, cx| dialogs.confirm(format!("{finish}?"), message, None, &finish, false, cx));
        cx.spawn(async move |this, cx| {
            if accepted.await {
                this.update(cx, |this, cx| {
                    if this.can_still_write(&session, cx) {
                        this.finish_switch(target, cx);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Switches again to the branch that a stopped switch was going to.
    pub fn finish_switch(&mut self, target: String, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx) else { return };
        let current = current_of(&session);
        self.bring_changes(session, target, current, cx);
    }

    /// Goes back from a switch that stopped to the branch that is still the current one. No question: what was changed since
    /// then stays.
    pub fn leave_stopped_switch(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx) else { return };
        let left: Notes = Arc::default();
        let (git, location) = parts(&session);
        let done = match &session.status.branch {
            Some(branch) => format!("Back on {branch}"),
            None => "Back on the commit you were on".to_string(),
        };
        let sink = left.clone();
        let task = self.run_write(
            "Going back…",
            None,
            OperationOptions::UNCANCELLABLE_WRITE,
            move |handle| {
                *sink.lock().expect("the notes are not poisoned") =
                    git.leave_stopped_switch(&location, handle.cancel())?;
                Ok(())
            },
            None,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if task.await {
                let (notice, short) = with_notes(done, &left);
                this.update(cx, |this, cx| this.show_shortened(&notice, short, cx)).ok();
            }
        })
        .detach();
    }

    fn ask_about_changes(&mut self, session: Rc<WorkspaceSession>, target: String, cx: &mut Context<Self>) {
        let current = current_of(&session);
        let dialog = cx.new(|_| SwitchWithChangesDialog::new(&target, &current, session.status.changes.len()));
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        cx.spawn(async move |this, cx| {
            if !shown.await {
                return;
            }
            this.update(cx, |this, cx| {
                if !this.can_still_write(&session, cx) {
                    return;
                }
                let session = this.session(cx).unwrap_or(session);
                if dialog.read(cx).bring_changes() {
                    this.bring_changes(session, target, current, cx);
                } else {
                    this.stash_and_switch(session, target, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// `git stash push --include-untracked -m "Before switching to …"`, then the switch, as one write. When the switch
    /// fails the error says so and that the changes are safe in the stash.
    fn stash_and_switch(&mut self, session: Rc<WorkspaceSession>, target: String, cx: &mut Context<Self>) {
        let message = Self::stash_message_before_switch(&target);
        let stashed = Arc::new(AtomicBool::new(false));
        let left: Notes = Arc::default();
        // the stash, when the switch failed and the changes stayed in it
        let kept: Arc<Mutex<Option<StashEntry>>> = Arc::default();
        let (git, location) = parts(&session);
        let clock = self.clock(cx);
        let engine_git = git.clone();
        let work = {
            let (stashed, left, target, message) = (stashed.clone(), left.clone(), target.clone(), message.clone());
            let kept = kept.clone();
            move |handle: OperationHandle| {
                handle.downloads_for(Some(Download::Stashed));
                Self::bring_large_files(&*clock, &git, &location, &target, true, &handle)?;
                let reporter = handle.clone();
                let pushed = Self::with_progress(
                    &*clock,
                    handle.clone(),
                    &format!("Stashing changes before switching to {target}"),
                    false,
                    false,
                    |progress, cancel| git.stash_with_progress(&location, Some(&message), true, Some(progress), cancel),
                )?;
                stashed.store(pushed.created, Ordering::SeqCst);
                let not_stashed = pushed.notices();
                reporter.report(Some(&format!("Switching to {target}…")), None);
                let clean = pushed.id.as_ref().and_then(|_| git.status(&location).ok());
                let switched = Self::with_progress(
                    &*clock,
                    handle,
                    &format!("Switching to {target}"),
                    false,
                    false,
                    |progress, cancel| Self::switch_noting(&git, &location, &target, &left, progress, cancel),
                );
                let keep = || {
                    // (not after one that stopped halfway: its files are in the way until it is finished or taken back)
                    if matches!(git.stopped_switch(&location, &Cancel::new()), Ok(None)) {
                        let all = git.stashes(&location).unwrap_or_default();
                        if let Some(entry) = all.into_iter().find(|stash| pushed.id.as_ref() == Some(&stash.id)) {
                            *kept.lock().expect("the stash is not poisoned") = Some(entry);
                        }
                    }
                };
                match switched {
                    // Nothing was changed: the changes come back, after a Cancel too.
                    Err(error)
                        if pushed.id.as_deref().zip(clean.as_ref()).is_some_and(|(id, clean)| {
                            Self::bring_changes_back(&*clock, &reporter, &git, &location, id, clean)
                        }) =>
                    {
                        reporter.say_when_cancelled(CANCELLED_AND_BACK);
                        Err(error)
                    }
                    // Else a Cancel stays one, and says where the changes are. (One that came after the first file was written is
                    // a switch that stopped halfway: an error, which the arm below explains.)
                    Err(error) if sgd_core::is_cancelled(&error) => {
                        if stashed.load(Ordering::SeqCst) {
                            keep();
                            reporter
                                .say_when_cancelled(&format!("Cancelled. Your changes are in the stash “{message}”"));
                        }
                        Err(error)
                    }
                    // The explanation first, Git's output after a blank line: the status row shows the first paragraph.
                    Err(error) if stashed.load(Ordering::SeqCst) => {
                        keep();
                        Err(anyhow!(
                            "Git did not switch to {target}. Your changes are safe in the stash “{message}”.\n\n{error}"
                        ))
                    }
                    Ok(()) => {
                        left.lock().expect("the notes are not poisoned").splice(0..0, not_stashed);
                        Ok(())
                    }
                    other => other,
                }
            }
        };
        let task = self.run_write_with_sign_in(
            format!("Stashing changes before switching to {target}…"),
            None,
            OperationOptions::UNCANCELLABLE_WRITE,
            &engine_git,
            Arc::new(work),
            None,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if !task.await {
                if let Some(entry) = kept.lock().expect("the stash is not poisoned").take() {
                    this.update(cx, |this, cx| this.offer_changes_back(session, entry, cx)).ok();
                }
                return;
            }
            let done = if stashed.load(Ordering::SeqCst) {
                format!("Switched to {target} · changes stashed")
            } else {
                format!("Switched to {target}")
            };
            let (notice, short) = with_notes(done, &left);
            this.update(cx, |this, cx| this.show_shortened(&notice, short, cx)).ok();
        })
        .detach();
    }

    /// "Bring them back" beside what the status row says about a switch that left the changes in the stash `entry`.
    pub(crate) fn offer_changes_back(
        &mut self,
        session: Rc<WorkspaceSession>,
        entry: StashEntry,
        cx: &mut Context<Self>,
    ) {
        if !self.same_checkout(&session, cx) {
            return;
        }
        let this = cx.entity().downgrade();
        let action = NoticeAction::new("Bring them back", move |_, cx| {
            let (this, session, entry) = (this.clone(), session.clone(), entry.clone());
            // (the button is run by the tracker, which the write needs itself)
            cx.defer(move |cx| {
                this.update(cx, |this, cx| this.bring_stash_back(session, entry, cx)).ok();
            });
        })
        .with_tooltip("Apply the stash with your changes and delete it");
        self.operations.update(cx, |tracker, cx| tracker.offer(action, cx));
    }

    /// The button: the stash is applied, and deleted when that gave no conflict.
    fn bring_stash_back(&mut self, session: Rc<WorkspaceSession>, entry: StashEntry, cx: &mut Context<Self>) {
        if !self.can_still_write(&session, cx) {
            return;
        }
        let title = entry.message.clone();
        let applied: Arc<Mutex<Option<StashApplyResult>>> = Arc::default();
        let (git, location) = parts(&session);
        let clock = self.clock(cx);
        let engine_git = git.clone();
        let work = {
            let applied = applied.clone();
            move |handle: OperationHandle| {
                handle.say_when_cancelled(&format!("Cancelled. Your changes are in the stash “{}”", entry.message));
                handle.downloads_for(Some(Download::Stashed));
                let result = Self::with_progress(
                    &*clock,
                    handle,
                    "Bringing your changes back",
                    false,
                    false,
                    |progress, cancel| git.apply_stash_with_progress(&location, &entry, true, Some(progress), cancel),
                )?;
                *applied.lock().expect("the result is not poisoned") = Some(result);
                Ok(())
            }
        };
        let task = self.run_write_with_sign_in(
            "Bringing your changes back…",
            None,
            OperationOptions::UNCANCELLABLE_WRITE,
            &engine_git,
            Arc::new(work),
            None,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if !task.await {
                return;
            }
            let result = applied.lock().expect("the result is not poisoned").take();
            if let Some(result) = result {
                let notice = StashActions::apply_notice(&title, true, &result);
                let short = StashActions::apply_short(&result);
                this.update(cx, |this, cx| this.show_shortened(&notice, short, cx)).ok();
            }
        })
        .detach();
    }

    /// A plain switch that carries the changes. When Git refuses because files would be overwritten, its message is
    /// shown with the offer to stash them and switch.
    fn bring_changes(
        &mut self,
        session: Rc<WorkspaceSession>,
        target: String,
        current: String,
        cx: &mut Context<Self>,
    ) {
        let refused: Arc<Mutex<Option<String>>> = Arc::default();
        let left: Notes = Arc::default();
        let (git, location) = parts(&session);
        let clock = self.clock(cx);
        let engine_git = git.clone();
        let work = {
            let (refused, left, target) = (refused.clone(), left.clone(), target.clone());
            move |handle: OperationHandle| {
                handle.downloads_for(Some(Download::Checkout));
                Self::bring_large_files(&*clock, &git, &location, &target, false, &handle)?;
                let result = Self::with_progress(
                    &*clock,
                    handle,
                    &format!("Switching to {target}"),
                    false,
                    false,
                    |progress, cancel| Self::switch_noting(&git, &location, &target, &left, progress, cancel),
                );
                match result {
                    // (no stash is made before a switch that stopped is finished: its refusal says what to do)
                    Err(error)
                        if Self::would_be_overwritten(&error.to_string())
                            && !error.to_string().contains("stopped halfway") =>
                    {
                        *refused.lock().expect("the refusal is not poisoned") = Some(error.to_string());
                        Ok(())
                    }
                    other => other,
                }
            }
        };
        let task = self.run_write_with_sign_in(
            format!("Switching to {target}…"),
            None,
            OperationOptions::UNCANCELLABLE_WRITE,
            &engine_git,
            Arc::new(work),
            None,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if !task.await {
                return;
            }
            let refusal = refused.lock().expect("the refusal is not poisoned").take();
            let Some(refusal) = refusal else {
                let (notice, short) = with_notes(format!("Switched to {target}"), &left);
                this.update(cx, |this, cx| this.show_shortened(&notice, short, cx)).ok();
                return;
            };
            let files = Self::overwritten_files(&refusal);
            let offered = this
                .update(cx, |this, cx| {
                    let subject = if files.len() == 1 { "This file has" } else { "These files have" };
                    let message = format!(
                        "{subject} changes that {target} would overwrite. Stash the changes so {target} starts clean, or cancel and keep working on {current}."
                    );
                    let shown = if files.is_empty() { refusal.trim().to_string() } else { files.join("\n") };
                    let title = format!("Git did not switch to {target}");
                    this.dialogs.update(cx, |dialogs, cx| {
                        dialogs.confirm(title, message, Some(shown.into()), "Stash and switch", false, cx)
                    })
                })
                .ok();
            let Some(offered) = offered else { return };
            if !offered.await {
                return;
            }
            this.update(cx, |this, cx| {
                let Some(now) = this.session(cx) else { return };
                if this.can_still_write(&now, cx) {
                    this.stash_and_switch(now, target, cx);
                }
            })
            .ok();
        })
        .detach();
    }
}
