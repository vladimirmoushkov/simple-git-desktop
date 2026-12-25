//! Port of `Header/HeaderActions.SwitchWithChanges.cs`: switching branches with uncommitted changes (stash and
//! switch, or bring the changes along). The dialog is `SwitchWithChangesDialog` (`header_dialogs.rs`).
//!
//! Deviation: the stash goes through `sgd_core::Git::stash` directly (the brief: `StashActions` is another port).

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::anyhow;
use gpui::{AppContext as _, Context};
use sgd_core::{Cancel, Git, Progress, RepositoryLocation, StoppedSwitch};

use super::header_actions::{HeaderActions, parts};
use super::header_actions_branches::noted;
use super::header_actions_switch_downloads::CANCELLED_AND_BACK;
use super::header_dialogs::SwitchWithChangesDialog;
use crate::operations::{OperationError, OperationHandle, OperationOptions};
use crate::workflow::{WorkspaceSession, finish_switch_text, stopped_switch_text};

/// The files a switch left as they were, each with its reason. They show as changed, and a commit of them would undo what
/// the branch says.
type Notes = Arc<Mutex<Vec<String>>>;

fn with_notes(done: String, left: &Notes) -> String {
    let notes = std::mem::take(&mut *left.lock().expect("the notes are not poisoned"));
    if notes.is_empty() { done } else { noted(&done, &notes) }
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
                let notice = with_notes(done, &left);
                this.update(cx, |this, cx| this.show_notice(&notice, cx)).ok();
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
        let (git, location) = parts(&session);
        let clock = self.clock(cx);
        let engine_git = git.clone();
        let work = {
            let (stashed, left, target, message) = (stashed.clone(), left.clone(), target.clone(), message.clone());
            move |handle: OperationHandle| {
                Self::bring_large_files(&*clock, &git, &location, &target, &handle)?;
                let reporter = handle.clone();
                let pushed = git.stash(&location, Some(&message), true, handle.cancel())?;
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
                match switched {
                    // Nothing was changed: the changes come back, after a Cancel too.
                    Err(error)
                        if pushed
                            .id
                            .as_deref()
                            .zip(clean.as_ref())
                            .is_some_and(|(id, clean)| Self::bring_changes_back(&git, &location, id, clean)) =>
                    {
                        reporter.say_when_cancelled(CANCELLED_AND_BACK);
                        Err(error)
                    }
                    // Else a Cancel stays one, and says where the changes are. (One that came after the first file was written is
                    // a switch that stopped halfway: an error, which the arm below explains.)
                    Err(error) if sgd_core::is_cancelled(&error) => {
                        if stashed.load(Ordering::SeqCst) {
                            reporter
                                .say_when_cancelled(&format!("Cancelled. Your changes are in the stash “{message}”"));
                        }
                        Err(error)
                    }
                    // The explanation first, Git's output after a blank line: the status row shows the first paragraph.
                    Err(error) if stashed.load(Ordering::SeqCst) => Err(anyhow!(
                        "Git did not switch to {target}. Your changes are safe in the stash “{message}”.\n\n{error}"
                    )),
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
                return;
            }
            let done = if stashed.load(Ordering::SeqCst) {
                format!("Switched to {target} · changes stashed")
            } else {
                format!("Switched to {target}")
            };
            let notice = with_notes(done, &left);
            this.update(cx, |this, cx| this.show_notice(&notice, cx)).ok();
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
                Self::bring_large_files(&*clock, &git, &location, &target, &handle)?;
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
                let notice = with_notes(format!("Switched to {target}"), &left);
                this.update(cx, |this, cx| this.show_notice(&notice, cx)).ok();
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
