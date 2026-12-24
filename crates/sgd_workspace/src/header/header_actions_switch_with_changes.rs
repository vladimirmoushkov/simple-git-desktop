//! Port of `Header/HeaderActions.SwitchWithChanges.cs`: switching branches with uncommitted changes (stash and
//! switch, or bring the changes along). The dialog is `SwitchWithChangesDialog` (`header_dialogs.rs`).
//!
//! Deviation: the stash goes through `sgd_core::Git::stash` directly (the brief: `StashActions` is another port).

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::anyhow;
use gpui::{AppContext as _, Context};
use sgd_core::{Cancel, Git, Progress, RepositoryLocation};

use super::header_actions::{HeaderActions, parts};
use super::header_actions_branches::noted;
use super::header_dialogs::SwitchWithChangesDialog;
use crate::operations::OperationOptions;
use crate::workflow::WorkspaceSession;

/// The files a switch left as they were, each with its reason. They show as changed, and a commit of them would undo what
/// the branch says.
type Notes = Arc<Mutex<Vec<String>>>;

fn with_notes(done: String, left: &Notes) -> String {
    let notes = std::mem::take(&mut *left.lock().expect("the notes are not poisoned"));
    if notes.is_empty() { done } else { noted(&done, &notes) }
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
        let current = session.status.branch.clone().unwrap_or_else(|| "a detached HEAD".to_string());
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
        let work = {
            let (stashed, left, target, message) = (stashed.clone(), left.clone(), target.clone(), message.clone());
            move |handle: crate::operations::OperationHandle| {
                let reporter = handle.clone();
                let pushed = git.stash(&location, Some(&message), true, handle.cancel())?;
                stashed.store(pushed.created, Ordering::SeqCst);
                reporter.report(Some(&format!("Switching to {target}…")), None);
                let switched = Self::with_progress(
                    &*clock,
                    handle,
                    &format!("Switching to {target}"),
                    false,
                    false,
                    |progress, cancel| Self::switch_noting(&git, &location, &target, &left, progress, cancel),
                );
                match switched {
                    // The explanation first, Git's output after a blank line: the status row shows the first paragraph.
                    Err(error) if stashed.load(Ordering::SeqCst) => Err(anyhow!(
                        "Git did not switch to {target}. Your changes are safe in the stash “{message}”.\n\n{error}"
                    )),
                    other => other,
                }
            }
        };
        let task = self.run_write(
            format!("Stashing changes before switching to {target}…"),
            None,
            OperationOptions::UNCANCELLABLE_WRITE,
            work,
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
        let work = {
            let (refused, left, target) = (refused.clone(), left.clone(), target.clone());
            move |handle: crate::operations::OperationHandle| {
                let result = Self::with_progress(
                    &*clock,
                    handle,
                    &format!("Switching to {target}"),
                    false,
                    false,
                    |progress, cancel| Self::switch_noting(&git, &location, &target, &left, progress, cancel),
                );
                match result {
                    Err(error) if Self::would_be_overwritten(&error.to_string()) => {
                        *refused.lock().expect("the refusal is not poisoned") = Some(error.to_string());
                        Ok(())
                    }
                    other => other,
                }
            }
        };
        let task = self.run_write(
            format!("Switching to {target}…"),
            None,
            OperationOptions::UNCANCELLABLE_WRITE,
            work,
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
