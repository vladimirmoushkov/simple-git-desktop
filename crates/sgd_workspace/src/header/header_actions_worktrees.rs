//! Port of `Header/HeaderActions.Worktrees.cs`: worktrees: new, lock, unlock, move, delete (PARITY §2,
//! MainWindow.Worktrees.cs).

use std::rc::Rc;
use std::sync::Arc;

use gpui::{AppContext as _, Context};
use sgd_core::{BranchDetails, BranchReference, Worktree};

use super::header_actions::{HeaderActions, parts};
use super::header_dialogs::{DeleteWorktreeDialog, LockWorktreeDialog, MoveWorktreeDialog, NewWorktreeDialog};
use super::repository_registry::WorktreeRules;
use super::sync_rules::n0;
use crate::operations::{Download, OperationError, OperationHandle, OperationOptions};
use crate::selectors::WorktreeItem;
use crate::settings::PathKeys;
use crate::workflow::{WorkspaceSession, display, unknown_state};

type WithTree = Box<dyn FnOnce(&mut HeaderActions, Rc<WorkspaceSession>, Worktree, &mut Context<HeaderActions>)>;

impl HeaderActions {
    /// The row's worktree, or (from a shortcut or menu without a row) the open one when it is linked. The cached rows
    /// answer at once (so the dialog opens in the same frame); they are read only when nothing was read yet for this
    /// repository. C#: `TargetAsync`.
    fn with_target(
        &mut self,
        item: Option<Arc<WorktreeItem>>,
        rule: fn(&Worktree) -> bool,
        then: WithTree,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session(cx) else { return };
        if let Some(item) = item {
            if rule(&item.tree) {
                then(self, session, item.tree.clone(), cx);
            }
            return;
        }
        let common = session.location.common_directory.to_string_lossy().into_owned();
        let checkout = session.checkout_path();
        let find = move |trees: &[Worktree]| {
            trees.iter().find(|tree| PathKeys::same(Some(&display(&tree.path)), Some(&checkout)) && rule(tree)).cloned()
        };
        if let Some(inventory) = self.cache.inventory(&common) {
            if let Some(tree) = find(&inventory.worktrees) {
                then(self, session, tree, cx);
            }
            return;
        }
        let (git, location) = parts(&session);
        let read = self.read_async("Reading worktrees…", move |_| git.worktrees(&location), cx);
        cx.spawn(async move |this, cx| {
            let Some(trees) = read.await else { return };
            this.update(cx, |this, cx| {
                if let Some(tree) = find(&trees) {
                    then(this, session, tree, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// "New worktree…": an existing branch gets a worktree as is; a new branch starts at the chosen start point; a
    /// branch already checked out elsewhere opens that worktree instead (R32 routing). The new worktree opens.
    pub fn new_worktree(&mut self, initial_branch: Option<String>, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        let Some(session) = self.session(cx) else { return };
        // The dialog opens at once with the cached branches; they and the remote branches are read again behind it.
        let current = session.status.branch.clone();
        let start_points = move |branches: &[BranchReference], details: Option<&BranchDetails>| {
            let mut starts = vec![current.clone().unwrap_or_else(|| "HEAD".to_string())];
            starts.extend(
                branches.iter().map(|branch| branch.name.clone()).filter(|name| Some(name) != current.as_ref()),
            );
            starts.extend(details.map(|details| details.remote_branches.clone()).unwrap_or_default());
            starts
        };
        let common = session.location.common_directory.to_string_lossy().into_owned();
        let cached: Vec<BranchReference> =
            self.cache.inventory(&common).map(|inventory| inventory.branches.to_vec()).unwrap_or_default();
        let cached_details = self.cache.details(&common);
        let dialog = cx.new(|_| {
            NewWorktreeDialog::new(
                &session.repository_name,
                &session.main_path,
                cached.clone(),
                &start_points(&cached, cached_details.as_ref()),
                initial_branch.as_deref(),
            )
        });
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        let (git, location, cache) = (session.git.clone(), session.location.clone(), self.cache.clone());
        let behind_points = start_points.clone();
        self.load_behind(
            &dialog,
            &session,
            "Reading branches…",
            move |cancel| async move {
                let details = cache.read_branch_details(&git, &location, &cancel)?;
                let inventory = cache.read_inventory(&git, &location)?;
                Ok((inventory.branches, details))
            },
            move |dialog: &mut NewWorktreeDialog, (branches, details), cx| {
                let starts = behind_points(&branches, Some(&details));
                dialog.update_branches(branches.to_vec(), &starts, cx)
            },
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
                let (name, occupied, folder, start, lock_after) = dialog.read_with(cx, |dialog, _| {
                    (
                        dialog.branch_text(),
                        dialog.occupied_by(),
                        dialog.folder_text(),
                        dialog.existing().is_none().then(|| dialog.start_point_text().unwrap_or_else(|| "HEAD".into())),
                        dialog.lock_checked(),
                    )
                });
                if let Some(occupied) = occupied {
                    this.open_with_notice(&occupied, &format!("{name} is already checked out in {occupied}."), cx);
                    return;
                }
                let folder = std::path::absolute(&folder).unwrap_or_else(|_| folder.clone().into());
                let folder_text = folder.to_string_lossy().into_owned();
                let (git, location) = parts(&session);
                let opened = folder_text.clone();
                let work_folder = folder.clone();
                let clock = this.clock(cx);
                this.run_write(
                    "Creating worktree…",
                    None,
                    OperationOptions::UNCANCELLABLE_WRITE,
                    move |handle: OperationHandle| {
                        let reporter = handle.clone();
                        handle.downloads_for(Some(Download::Checkout));
                        Self::with_progress(&*clock, handle, "Creating worktree", false, false, |progress, cancel| {
                            git.add_worktree(&location, &work_folder, &name, start.as_deref(), Some(progress), cancel)
                        })?;
                        if lock_after {
                            reporter.report(Some("Locking the new worktree…"), None);
                            let trees = git.worktrees(&location)?;
                            if let Some(created) = trees
                                .iter()
                                .find(|tree| PathKeys::same(Some(&display(&tree.path)), Some(&display(&work_folder))))
                            {
                                git.lock_worktree(&location, created, None)?;
                            }
                        }
                        Ok(())
                    },
                    Some(Box::new(move |this, cx| {
                        this.open_with_notice(&opened, &format!("Worktree created at {opened}"), cx)
                    })),
                    cx,
                )
                .detach();
            })
            .ok();
        })
        .detach();
    }

    /// "Lock…" with an optional reason (R32 asked "Reason (optional)").
    pub fn lock_worktree(&mut self, item: Option<Arc<WorktreeItem>>, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        self.with_target(
            item,
            WorktreeRules::can_lock,
            Box::new(|this, session, tree, cx| {
                let dialog = cx.new(|_| LockWorktreeDialog::new(&tree));
                let shown = this.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
                cx.spawn(async move |this, cx| {
                    if !shown.await {
                        return;
                    }
                    this.update(cx, |this, cx| {
                        if !this.can_still_write(&session, cx) {
                            return;
                        }
                        let reason = dialog.read(cx).reason_text();
                        let (git, location) = parts(&session);
                        let notice = format!("Locked {}", tree.name());
                        this.run_write(
                            "Locking worktree…",
                            Some(notice),
                            OperationOptions::UNCANCELLABLE_WRITE,
                            move |_| git.lock_worktree(&location, &tree, Some(&reason)),
                            None,
                            cx,
                        )
                        .detach();
                    })
                    .ok();
                })
                .detach();
            }),
            cx,
        );
    }

    /// "Unlock": no prompt (R32).
    pub fn unlock_worktree(&mut self, item: Option<Arc<WorktreeItem>>, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        self.with_target(
            item,
            WorktreeRules::can_unlock,
            Box::new(|this, session, tree, cx| {
                let (git, location) = parts(&session);
                let notice = format!("Unlocked {}", tree.name());
                this.run_write(
                    "Unlocking worktree…",
                    Some(notice),
                    OperationOptions::UNCANCELLABLE_WRITE,
                    move |_| git.unlock_worktree(&location, &tree),
                    None,
                    cx,
                )
                .detach();
            }),
            cx,
        );
    }

    /// "Move…": into a parent folder (under the worktree's name) or to a new path; the moved worktree reopens if it
    /// was open.
    pub fn move_worktree(&mut self, item: Option<Arc<WorktreeItem>>, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        self.with_target(
            item,
            WorktreeRules::can_move,
            Box::new(|this, session, tree, cx| {
                let dialog = cx.new(|_| MoveWorktreeDialog::new(tree.clone()));
                let shown = this.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
                cx.spawn(async move |this, cx| {
                    if !shown.await {
                        return;
                    }
                    this.update(cx, |this, cx| {
                        let Some(destination) = dialog.read(cx).destination.clone() else { return };
                        if !this.can_still_write(&session, cx) {
                            return;
                        }
                        let is_active = PathKeys::same(Some(&display(&tree.path)), Some(&session.checkout_path()));
                        let target = display(&destination);
                        let notice = format!("Moved {} to {target}", tree.name());
                        let (git, location) = parts(&session);
                        let after_notice = notice.clone();
                        let after_target = target.clone();
                        this.run_write(
                            "Moving worktree…",
                            Some(notice),
                            OperationOptions::UNCANCELLABLE_WRITE,
                            move |_| git.move_worktree(&location, &tree, &destination),
                            is_active.then(|| {
                                Box::new(move |this: &mut HeaderActions, cx: &mut Context<HeaderActions>| {
                                    this.open_with_notice(&after_target, &after_notice, cx)
                                })
                                    as Box<dyn FnOnce(&mut HeaderActions, &mut Context<HeaderActions>)>
                            }),
                            cx,
                        )
                        .detach();
                    })
                    .ok();
                })
                .detach();
            }),
            cx,
        );
    }

    /// "Delete…": confirms naming the folder. The confirmation opens at once and checks behind it that the worktree
    /// is still a clean, unlocked linked worktree (a dirty one gets an explanation instead of a Git error) and, for
    /// the open worktree, that another checkout is present; Delete waits for that check and is disabled when it
    /// fails. Deleting the open worktree runs Git from the main checkout (or another present one) and opens it
    /// afterwards (R32).
    pub fn delete_worktree(&mut self, item: Option<Arc<WorktreeItem>>, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        self.with_target(
            item,
            WorktreeRules::can_delete,
            Box::new(|this, session, tree, cx| {
                let is_active = PathKeys::same(Some(&display(&tree.path)), Some(&session.checkout_path()));
                let dialog = cx.new(|_| DeleteWorktreeDialog::new(tree.clone()));
                let shown = this.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
                let (git, location) = parts(&session);
                let read_tree = tree.clone();
                let apply_tree = tree.clone();
                this.load_behind(
                    &dialog,
                    &session,
                    &format!("Checking {}…", tree.name()),
                    move |_| async move {
                        let trees = git.worktrees(&location)?;
                        let listed = trees
                            .iter()
                            .find(|candidate| {
                                PathKeys::same(Some(&display(&candidate.path)), Some(&display(&read_tree.path)))
                            })
                            .cloned();
                        let Some(listed) = listed else { return Ok((trees, None, None, false)) };
                        // An earlier removal that stopped halfway deleted committed files, or the whole folder: they
                        // show as changes (or the worktree as prunable), but they are the removal's own. The removal
                        // itself proves every file that is still there.
                        let pending = git.worktree_removal_pending(&location, &listed);
                        let finishes = pending && !listed.is_main && !listed.is_bare && !listed.is_locked;
                        if !WorktreeRules::can_delete(&listed) && !finishes {
                            return Ok((trees, Some(listed), None, false));
                        }
                        // a folder that is gone has no status to read
                        let status = if listed.is_prunable {
                            None
                        } else {
                            let opened = git.open(&read_tree.path)?;
                            Some(git.status(&opened)?)
                        };
                        Ok((trees, Some(listed), status, pending))
                    },
                    move |dialog: &mut DeleteWorktreeDialog, (trees, listed, status, pending), cx| {
                        let name = apply_tree.name();
                        let changed = status.as_ref().map(|status| status.changes.len()).unwrap_or(0);
                        let fallback = WorktreeRules::delete_fallback(&trees, &apply_tree).cloned();
                        if listed.is_none() || (status.is_none() && !pending) {
                            let locked = listed.as_ref().is_some_and(|listed| listed.is_locked);
                            dialog.refuse(
                                if locked {
                                    format!("{name} is locked. A locked worktree is not deleted; unlock it first.")
                                } else {
                                    format!("{name} is no longer a worktree that can be deleted.")
                                },
                                cx,
                            );
                        } else if changed > 0 && !pending {
                            dialog.refuse(
                                format!(
                                    "{name} has uncommitted changes. Only a clean worktree is deleted: commit, stash or discard the {} changed {} first.",
                                    n0(changed as i64),
                                    if changed == 1 { "file" } else { "files" }
                                ),
                                cx,
                            );
                        } else if let Some(unknown) = status.as_ref().and_then(unknown_state) {
                            // A status that left files out, or was refused, does not say the worktree is clean.
                            dialog.refuse(format!("{name} cannot be deleted from here: {unknown}"), cx);
                        } else if is_active && fallback.is_none() {
                            dialog.refuse("Open a different checkout before removing this one.", cx);
                        } else {
                            dialog.passed(fallback, cx);
                        }
                    },
                    Some(Box::new(|dialog: &mut DeleteWorktreeDialog, error, cx| {
                        dialog.refuse(OperationError::from_error(&error, None).summary, cx)
                    })),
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
                        let target = dialog.read(cx).fallback().cloned();
                        if is_active && target.is_none() {
                            return;
                        }
                        let (git, location) = parts(&session);
                        let name = tree.name();
                        let notice = format!("Deleted worktree {name}");
                        let after_target = target.clone();
                        let after_notice = notice.clone();
                        this.run_write(
                            "Deleting worktree…",
                            Some(notice),
                            OperationOptions::UNCANCELLABLE_WRITE,
                            move |_| {
                                let location = match (&target, is_active) {
                                    (Some(target), true) => git.open(&target.path)?,
                                    _ => location,
                                };
                                git.remove_worktree(&location, &tree)
                            },
                            after_target.filter(|_| is_active).map(|target| {
                                Box::new(move |this: &mut HeaderActions, cx: &mut Context<HeaderActions>| {
                                    this.open_with_notice(&display(&target.path), &after_notice, cx)
                                }) as Box<dyn FnOnce(&mut HeaderActions, &mut Context<HeaderActions>)>
                            }),
                            cx,
                        )
                        .detach();
                    })
                    .ok();
                })
                .detach();
            }),
            cx,
        );
    }
}
