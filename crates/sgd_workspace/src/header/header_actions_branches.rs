//! Port of `Header/HeaderActions.Branches.cs`: branches: switch, new, merge into current, delete (PARITY §3).

use std::collections::HashSet;
use std::sync::Arc;

use gpui::{AppContext as _, Context};
use sgd_core::BranchReference;

use super::header_actions::{CHECKOUT_CHANGED, HeaderActions, parts};
use super::header_dialogs::NewBranchDialog;
use crate::operations::OperationOptions;
use crate::selectors::BranchItem;

fn names<'a>(branches: impl IntoIterator<Item = &'a BranchReference>) -> HashSet<String> {
    branches.into_iter().map(|branch| branch.name.clone()).collect()
}

impl HeaderActions {
    /// Choosing a branch: the current one does nothing, one checked out elsewhere opens that worktree, else switch.
    /// With uncommitted changes (untracked files count) the user chooses first: stash them, or bring them along.
    pub fn switch_branch(&mut self, item: Option<Arc<BranchItem>>, cx: &mut Context<Self>) {
        let Some(item) = item else { return };
        let Some(session) = self.session(cx) else { return };
        if item.item.is_current {
            return;
        }
        if item.is_checked_out_elsewhere(Some(&session.checkout_path())) {
            let path = item.worktree_path().unwrap_or_default();
            self.open_with_notice(&path, &format!("{} is already checked out in {path}.", item.branch.name), cx);
            return;
        }
        let name = item.branch.name.clone();
        if !session.status.changes.is_empty() {
            self.switch_with_changes(session, name, cx);
            return;
        }
        let (git, location) = parts(&session);
        let subject = format!("Switching to {name}");
        let clock = self.clock(cx);
        // Files the built-in engine could not write as the branch has them are said beside the result: they show as
        // changed. (Git prints such warnings itself and the status row keeps only its first line.)
        let notes: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let (sink, switched) = (notes.clone(), name.clone());
        let task = self.run_write(
            format!("Switching to {name}…"),
            Some(format!("Switched to {name}")),
            OperationOptions::UNCANCELLABLE_WRITE,
            move |handle| {
                Self::with_progress(&*clock, handle, &subject, false, false, |progress, cancel| {
                    *sink.lock().expect("the notes are not poisoned") =
                        git.switch_noticing(&location, &name, Some(progress), cancel)?;
                    Ok(())
                })
            },
            None,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if task.await {
                let notes = std::mem::take(&mut *notes.lock().expect("the notes are not poisoned"));
                if !notes.is_empty() {
                    this.update(cx, |this, cx| {
                        this.show_notice(&format!("Switched to {switched}. {}", notes.join(" ")), cx)
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    /// "New branch…" at the current commit.
    pub fn new_branch(&mut self, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        let Some(session) = self.session(cx) else { return };
        // The dialog opens at once with the cached branch names; they are read again behind it.
        let common = session.location.common_directory.to_string_lossy().into_owned();
        let cached =
            self.cache.inventory(&common).map(|inventory| names(inventory.branches.iter())).unwrap_or_default();
        let dialog = cx.new(|_| NewBranchDialog::new(&session.worktree_name, session.status.head.as_deref(), cached));
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        let (git, location, cache) = (session.git.clone(), session.location.clone(), self.cache.clone());
        self.load_behind(
            &dialog,
            &session,
            "Reading branches…",
            move |_| async move { cache.read_inventory(&git, &location) },
            |dialog: &mut NewBranchDialog, inventory, cx| dialog.update_existing(names(inventory.branches.iter()), cx),
            None,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if !shown.await {
                return;
            }
            this.update(cx, |this, cx| {
                if !this.can_still_write(&session, cx) {
                    return;
                }
                let name = dialog.read(cx).name_text();
                let (git, location) = parts(&session);
                this.run_write(
                    "Creating branch…",
                    Some(format!("Switched to {name}")),
                    OperationOptions::UNCANCELLABLE_WRITE,
                    move |_| git.create_branch(&location, &name),
                    None,
                    cx,
                )
                .detach();
            })
            .ok();
        })
        .detach();
    }

    /// "Merge into current…": the row is the source; confirms naming both branches; Git fast-forwards when it can.
    pub fn merge_branch(&mut self, item: Option<Arc<BranchItem>>, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        let Some(item) = item else { return };
        let Some(session) = self.session(cx) else { return };
        let (Some(current), Some(head)) = (session.status.branch.clone(), session.status.head.clone()) else { return };
        let source = item.branch.name.clone();
        let confirmed = self.dialogs.update(cx, |dialogs, cx| {
            dialogs.confirm(
                format!("Merge {source} into {current}?"),
                "Git fast-forwards when it can and otherwise creates a merge commit. If there are conflicts, the merge stops for you to resolve them.",
                Some(format!("{source} → {current}").into()),
                "Merge",
                false,
                cx,
            )
        });
        cx.spawn(async move |this, cx| {
            if !confirmed.await {
                return;
            }
            this.update(cx, |this, cx| {
                if !this.can_still_write(&session, cx) {
                    return;
                }
                if this.session(cx).is_none_or(|now| now.status.head.as_deref() != Some(head.as_str())) {
                    this.show_notice(CHECKOUT_CHANGED, cx);
                    return;
                }
                let (git, location) = parts(&session);
                let subject = format!("Merging {source} into {current}");
                let clock = this.clock(cx);
                this.run_write(
                    format!("{subject}…"),
                    Some(format!("Merged {source} into {current}")),
                    OperationOptions::UNCANCELLABLE_WRITE,
                    move |handle| {
                        Self::with_progress(&*clock, handle, &subject, false, false, |progress, cancel| {
                            git.merge_branch(&location, &current, &head, &source, Some(progress), cancel)
                        })
                    },
                    None,
                    cx,
                )
                .detach();
            })
            .ok();
        })
        .detach();
    }

    /// "Delete…": a branch no worktree has checked out; Git deletes it only when merged (R32 "Choose a merged local
    /// branch").
    pub fn delete_branch(&mut self, item: Option<Arc<BranchItem>>, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        let Some(item) = item else { return };
        let Some(session) = self.session(cx) else { return };
        if item.item.is_current || item.branch.worktree_path.is_some() {
            return;
        }
        let name = item.branch.name.clone();
        let confirmed = self.dialogs.update(cx, |dialogs, cx| {
            dialogs.confirm(
                format!("Delete branch {name}?"),
                "Git deletes it only if its commits are merged into its upstream or the current branch; otherwise nothing changes.",
                Some(name.clone().into()),
                "Delete branch",
                true,
                cx,
            )
        });
        cx.spawn(async move |this, cx| {
            if !confirmed.await {
                return;
            }
            this.update(cx, |this, cx| {
                if !this.can_still_write(&session, cx) {
                    return;
                }
                let (git, location) = parts(&session);
                this.run_write(
                    "Deleting branch…",
                    Some(format!("Deleted {name}")),
                    OperationOptions::UNCANCELLABLE_WRITE,
                    move |_| git.delete_branch(&location, &name),
                    None,
                    cx,
                )
                .detach();
            })
            .ok();
        })
        .detach();
    }
}
