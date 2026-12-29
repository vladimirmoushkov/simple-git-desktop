//! Port of `Header/HeaderActions.Worktrees.cs`: worktrees: new, lock, unlock, move, delete (PARITY §2,
//! MainWindow.Worktrees.cs).

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui::{AppContext as _, Context};
use sgd_core::{
    BranchDetails, BranchReference, HalfMadeKind, HalfMadeRefusal, HalfMadeWorktree, Worktree, half_made_refusal,
};

use super::header_actions::{HeaderActions, parts};
use super::header_actions_branches::noted;
use super::header_dialogs::{
    DeleteWorktreeDialog, LockWorktreeDialog, MoveWorktreeDialog, NewWorktreeDialog, RemoveLeftDialog,
};
use super::repository_registry::WorktreeRules;
use super::sync_rules::n0;
use crate::dialogs::DialogModel;
use crate::operations::{Download, NoticeAction, OperationError, OperationHandle, OperationOptions};
use crate::selectors::WorktreeItem;
use crate::settings::PathKeys;
use crate::workflow::{WorkspaceSession, display, unknown_state};

type WithTree = Box<dyn FnOnce(&mut HeaderActions, Rc<WorkspaceSession>, Worktree, &mut Context<HeaderActions>)>;

/// What came of "Remove what is left", where it is not a plain failure.
enum Removed {
    Done(Vec<String>),
    MoreLost,
    Finished(String, Option<Worktree>),
}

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
                &session.repository_name(),
                &session.main_path,
                cached.clone(),
                &start_points(&cached, cached_details.as_ref()),
                initial_branch.as_deref(),
            )
        });
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        let (git, location, cache) = (session.git.clone(), session.location.clone(), self.cache.clone());
        let behind_points = start_points.clone();
        let workspace = self.workspace.clone();
        let taken = workspace.read(cx).takes_busy_list_read();
        self.load_behind(
            &dialog,
            &session,
            "Reading branches…",
            move |cancel| async move {
                if taken {
                    let reason = "the file of a branch is in use".into();
                    return Err(anyhow::Error::new(sgd_core::Busy { operation: "branches".into(), reason }));
                }
                let (inventory, details) = cache.read_branches(&git, &location, &cancel)?;
                Ok((inventory.branches, details))
            },
            move |dialog: &mut NewWorktreeDialog, (branches, details), cx| {
                let starts = behind_points(&branches, Some(&details));
                dialog.update_branches(branches.to_vec(), &starts, cx)
            },
            // (the dialog keeps the branches it opened with; the header's reading is planned again)
            Some(Box::new(move |_: &mut NewWorktreeDialog, error, cx| {
                if sgd_core::busy(&error).is_some() {
                    workspace.update(cx, |workspace, cx| workspace.lists_read(true, cx));
                }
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
                    this.open_branch_worktree(name, occupied, cx);
                    return;
                }
                let folder = std::path::absolute(&folder).unwrap_or_else(|_| folder.clone().into());
                let folder_text = folder.to_string_lossy().into_owned();
                let (git, location) = parts(&session);
                let opened = folder_text.clone();
                let work_folder = folder.clone();
                let clock = this.clock(cx);
                let engine_git = git.clone();
                this.run_write_with_sign_in(
                    "Creating worktree…",
                    None,
                    OperationOptions::UNCANCELLABLE_WRITE,
                    &engine_git,
                    Arc::new(move |handle: OperationHandle| {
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
                    }),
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

    /// Opens the worktree at `path`, which has `branch` checked out. One whose making was stopped is not opened: its
    /// folder is not whole.
    pub fn open_branch_worktree(&mut self, branch: String, path: String, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx) else { return };
        let (git, location) = parts(&session);
        let read = self.read_async(
            "Reading worktrees…",
            // (where these cannot be looked for, the worktree opens as before)
            move |_| Ok(git.half_made_worktrees(&location).unwrap_or_default()),
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Some(half_made) = read.await else { return };
            this.update(cx, |this, cx| {
                if !this.same_checkout(&session, cx) {
                    return;
                }
                let is_half_made = half_made.iter().filter(|half| half.kind == HalfMadeKind::Worktree).any(|half| {
                    half.folder.as_deref().is_some_and(|folder| PathKeys::same(Some(&display(folder)), Some(&path)))
                });
                if is_half_made {
                    let text = format!(
                        "{branch} is checked out in {path}, a worktree whose creation was interrupted: remove what is left \
                         of it in the list of worktrees."
                    );
                    this.show_shortened(&text, Some("Unfinished worktree".into()), cx);
                } else {
                    this.open_with_notice(&path, &format!("{branch} is already checked out in {path}."), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// "Open folder" on the row of a folder that an earlier removal set aside and did not finish: the person looks
    /// into it and deletes it.
    pub fn open_left_folder(&mut self, item: Option<Arc<WorktreeItem>>, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        let Some(folder) = item.and_then(|item| item.left_of(HalfMadeKind::Unproven)?.folder.clone()) else { return };
        let Some(launcher) = self.gates.launcher() else { return };
        let folder = display(&folder);
        let work = cx.background_spawn(crate::threading::caught_into(async move { launcher.open_folder(&folder) }));
        cx.spawn(async move |this, cx| {
            if let Err(error) = work.await {
                let error = OperationError::from_text(error.message(), Some("Open folder"));
                this.update(cx, |this, cx| this.operations.update(cx, |tracker, cx| tracker.report_error(error, cx)))
                    .ok();
            }
        })
        .detach();
    }

    /// "Remove what is left…" on the row of a worktree whose making was stopped.
    pub fn remove_left_worktree(&mut self, item: Option<Arc<WorktreeItem>>, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        let Some(half) = item.and_then(|item| item.left_of(HalfMadeKind::Worktree).cloned()) else { return };
        let Some(session) = self.session(cx) else { return };
        self.ask_to_remove_left(session, half, cx);
    }

    fn ask_to_remove_left(&mut self, session: Rc<WorkspaceSession>, half: HalfMadeWorktree, cx: &mut Context<Self>) {
        let dialog = cx.new(|_| RemoveLeftDialog::new(&half));
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        let (git, location) = parts(&session);
        let id = half.id.clone();
        self.load_behind(
            &dialog,
            &session,
            "Looking at its files…",
            move |_| async move { git.lost_with_half_made_worktree(&location, &id) },
            |dialog: &mut RemoveLeftDialog, files, cx| dialog.loaded(files, cx),
            Some(Box::new(|dialog: &mut RemoveLeftDialog, error, cx| {
                dialog.dialog_mut().error = Some(OperationError::from_error(&error, None).summary);
                cx.notify();
            })),
            cx,
        );
        cx.spawn(async move |this, cx| {
            if !shown.await {
                return;
            }
            let Ok(Some((write, answer))) = this.update(cx, |this, cx| {
                if !this.can_still_write(&session, cx) {
                    return None;
                }
                let dialog = dialog.read(cx);
                let (confirmed, nobody) = (dialog.files()?.clone(), dialog.says_nobody_makes_it());
                let (git, location) = parts(&session);
                let (id, folder) = (half.id.clone(), half.folder.clone());
                let answer: Arc<Mutex<Option<Removed>>> = Arc::default();
                let said = answer.clone();
                let write = this.run_write(
                    "Removing what is left of the worktree…",
                    None,
                    OperationOptions::UNCANCELLABLE_WRITE,
                    move |_| {
                        let removed = match git.remove_half_made_worktree(&location, &id, &confirmed, nobody) {
                            Ok(notes) => Removed::Done(notes),
                            Err(error) => match half_made_refusal(&error) {
                                Some(HalfMadeRefusal::MoreLost(_)) => Removed::MoreLost,
                                // (with the worktree as the list has it, for "Unlock")
                                Some(refusal @ HalfMadeRefusal::Finished) => {
                                    let listed = git.worktrees(&location)?.into_iter().find(|tree| {
                                        folder.as_deref().is_some_and(|folder| {
                                            PathKeys::same(Some(&display(&tree.path)), Some(&display(folder)))
                                        })
                                    });
                                    Removed::Finished(refusal.to_string(), listed)
                                }
                                _ => return Err(error),
                            },
                        };
                        *said.lock().expect("the answer is not poisoned") = Some(removed);
                        Ok(())
                    },
                    None,
                    cx,
                );
                Some((write, answer))
            }) else {
                return;
            };
            if !write.await {
                return;
            }
            let removed = answer.lock().expect("the answer is not poisoned").take();
            this.update(cx, |this, cx| match removed {
                Some(Removed::Done(notes)) => {
                    let name = half.folder.as_deref().and_then(|folder| folder.file_name());
                    let name = name.map_or_else(|| half.id.clone(), |name| name.to_string_lossy().into_owned());
                    let text = noted(&format!("Removed what was left of {name}"), &notes);
                    this.show_shortened(&text, Some("Removed what was left".into()), cx);
                }
                // asked again, with what is there now
                Some(Removed::MoreLost) => this.ask_to_remove_left(session, half, cx),
                Some(Removed::Finished(said, listed)) => this.offer_unlock(&said, listed, cx),
                None => {}
            })
            .ok();
        })
        .detach();
    }

    /// The refusal of a worktree that is complete but for its mark, with "Unlock" beside it.
    fn offer_unlock(&mut self, said: &str, tree: Option<Worktree>, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        self.operations.update(cx, |tracker, cx| {
            tracker.report_error(OperationError::from_text(said, None), cx);
            let Some(tree) = tree else { return };
            tracker.offer(
                NoticeAction::new("Unlock", move |_, cx| {
                    let item = Arc::new(WorktreeItem::new(tree.clone(), false));
                    let this = this.clone();
                    // (the button is pressed while the tracker is held)
                    cx.defer(move |cx| {
                        this.update(cx, |this, cx| this.unlock_worktree(Some(item), cx)).ok();
                    });
                }),
                cx,
            );
        });
    }

    /// "Move…": into a parent folder (under the worktree's name) or to a new path; the moved worktree reopens if it
    /// was open. For a Missing worktree the dialog asks where its folder is now, and the engine registers that place.
    pub fn move_worktree(&mut self, item: Option<Arc<WorktreeItem>>, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        self.with_target(
            item,
            WorktreeRules::can_move,
            Box::new(|this, session, tree, cx| {
                let is_missing = tree.is_prunable;
                let dialog = cx.new(|_| match is_missing {
                    true => MoveWorktreeDialog::of_missing(tree.clone(), session.git.clone(), session.location.clone()),
                    false => MoveWorktreeDialog::new(tree.clone()),
                });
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
                        let notice = match is_missing {
                            true => format!("Worktree {} is now at {target}", tree.name()),
                            false => format!("Moved {} to {target}", tree.name()),
                        };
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
                            // Cancel ends the count of what submodules would lose; what has begun to delete goes on.
                            OperationOptions::WRITE,
                            move |handle| {
                                let location = match (&target, is_active) {
                                    (Some(target), true) => git.open(&target.path)?,
                                    _ => location,
                                };
                                git.remove_worktree_with_cancel(&location, &tree, 0, handle.cancel())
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
