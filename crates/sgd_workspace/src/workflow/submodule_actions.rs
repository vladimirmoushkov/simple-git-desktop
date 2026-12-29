//! Port of `Workflow/SubmoduleActions.cs`.
//!
//! The submodule commands: open a submodule as a repository and go back to its superproject, initialize, check out the
//! recorded commit (one or all), check out the latest commit of the branch it follows, stage the new commit, and sync its
//! URL; add and remove a submodule. Every write goes through Core's write lock as one operation in the status row, with
//! Git's progress and Cancel while data moves; it is followed by a background refresh. A checkout that would move a
//! submodule with changes inside, or leave commits on no branch behind, asks first. UI thread.
//!
//! Deviations: an entity; each action returns a GPUI `Task` of the C# `Task<bool>`. A command handler has no
//! parameter, so a registered command acts on the submodule the comparison area shows; a view that has a list row in
//! hand calls the public methods with that row's entry (and asks `*_blocked` for the button's state and tooltip with
//! `Some(entry)`: C#'s command parameter). A dialog opens in the same frame as the action.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, AppContext as _, AsyncApp, Context, Entity, SharedString, Subscription, Task, WeakEntity};
use sgd_core::{
    Cancel, CancelOnDrop, Git, LostWithSubmodule, Progress, RepositoryLocation, StayingRepository, StaysWithSubmodule,
    SubmoduleEntry, WriteKind, kept_commits::AtMost,
};

use super::submodule_dialogs::AddSubmoduleDialog;
use super::submodules_workflow::short;
use super::{
    ChangesActions, ChangesWorkflow, FileItem, SubmoduleItem, SubmoduleScan, SubmodulesEvent, SubmodulesWorkflow,
    WorkspaceController, WorkspaceEvent, WorkspaceSession, group,
};
use crate::commands::{CommandHandler, CommandRegistry, submodule_commands as ids};
use crate::dialogs::{ConfirmationDialog, DialogModel, DialogService};
use crate::header::{BLOCKED_BY_WRITE, CHECKOUT_CHANGED};
use crate::operations::{GitOperationProgress, OperationError, OperationHandle, OperationOptions, OperationTracker};
use crate::settings::PathKeys;
use crate::shell::TitleBarViewModel;
use crate::signin::run_asking;

const REFLOG_NOTE: &str = "Commits checked out on no branch are left behind; Git's reflog keeps them for a while.";

/// Where Back goes: the superproject's folder, the submodule's path in it, and whether Open came from the list.
struct ReturnTo {
    superproject: String,
    path: String,
    from_list: bool,
}

/// What a command reads: the controller, the submodules workflow and the Changes workflow.
#[derive(Clone)]
struct Handles {
    workspace: Entity<WorkspaceController>,
    list: Entity<SubmodulesWorkflow>,
    scan: Entity<SubmoduleScan>,
    changes: Entity<ChangesWorkflow>,
}

/// C#: `SubmoduleActions`.
pub struct SubmoduleActions {
    handles: Handles,
    operations: Entity<OperationTracker>,
    /// Its header actions have the dialogs that a sign-in is asked with.
    title: WeakEntity<TitleBarViewModel>,
    changes_actions: Entity<ChangesActions>,
    commands: Entity<CommandRegistry>,
    dialogs: Entity<DialogService>,
    return_to: Option<ReturnTo>,
    /// A just-added submodule: select it in the list when the next list arrives.
    select_when_listed: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl SubmoduleActions {
    pub fn new(
        workspace: Entity<WorkspaceController>,
        operations: Entity<OperationTracker>,
        changes_actions: Entity<ChangesActions>,
        commands: Entity<CommandRegistry>,
        dialogs: Entity<DialogService>,
        title: WeakEntity<TitleBarViewModel>,
        cx: &mut Context<Self>,
    ) -> Self {
        let handles = {
            let controller = workspace.read(cx);
            Handles {
                list: controller.submodule_list().clone(),
                scan: controller.submodules().clone(),
                changes: controller.changes().clone(),
                workspace: workspace.clone(),
            }
        };
        let subscriptions = vec![
            cx.subscribe(&handles.list, |this, _, event: &SubmodulesEvent, cx| match event {
                SubmodulesEvent::TargetChanged => this.refresh_commands(cx),
                SubmodulesEvent::ListApplied => {
                    this.select_added(cx);
                    this.refresh_commands(cx);
                }
                _ => {}
            }),
            cx.subscribe(&workspace, |this, _, event: &WorkspaceEvent, cx| {
                if matches!(event, WorkspaceEvent::Opened) {
                    this.return_to_list(cx);
                }
            }),
            cx.observe(&workspace, |this, _, cx| this.refresh_commands(cx)),
        ];
        let this = Self {
            handles,
            operations,
            title,
            changes_actions,
            commands,
            dialogs,
            return_to: None,
            select_when_listed: None,
            _subscriptions: subscriptions,
        };
        this.attach(cx);
        this.refresh_commands(cx);
        this
    }

    // ------------------------------------------------------------------ why a command is disabled

    /// The submodule the comparison area shows, when it shows one (the commands' target).
    pub fn detail_target(&self, cx: &App) -> Option<SubmoduleEntry> {
        self.handles.detail_target(cx)
    }

    /// Why Open is disabled for `entry` (`None`: the detail's), or `None`.
    pub fn open_blocked(&self, entry: Option<&SubmoduleEntry>, cx: &App) -> Option<String> {
        self.handles.open_blocked(entry, cx)
    }

    pub fn initialize_blocked(&self, entry: Option<&SubmoduleEntry>, cx: &App) -> Option<String> {
        self.handles.initialize_blocked(entry, cx)
    }

    pub fn move_blocked(&self, entry: Option<&SubmoduleEntry>, latest: bool, cx: &App) -> Option<String> {
        self.handles.move_blocked(entry, latest, cx)
    }

    pub fn stage_blocked(&self, entry: Option<&SubmoduleEntry>, cx: &App) -> Option<String> {
        self.handles.stage_blocked(entry, cx)
    }

    pub fn update_all_blocked(&self, cx: &App) -> Option<String> {
        self.handles.update_all_blocked(cx)
    }

    pub fn initialize_all_blocked(&self, cx: &App) -> Option<String> {
        self.handles.initialize_all_blocked(cx)
    }

    pub fn sync_blocked(&self, entry: Option<&SubmoduleEntry>, cx: &App) -> Option<String> {
        self.handles.sync_blocked(entry, cx)
    }

    pub fn back_blocked(&self, cx: &App) -> Option<String> {
        self.handles.back_blocked(cx)
    }

    pub fn add_blocked(&self, cx: &App) -> Option<String> {
        self.handles.add_blocked(cx)
    }

    pub fn remove_blocked(&self, entry: Option<&SubmoduleEntry>, cx: &App) -> Option<String> {
        self.handles.remove_blocked(entry, cx)
    }

    /// The listed entry of a list row (the list's latest read of its path), else the row's own.
    pub fn entry_of_item(&self, item: &SubmoduleItem, cx: &App) -> SubmoduleEntry {
        self.handles.resolve(Some(&item.entry), cx).unwrap_or_else(|| item.entry.clone())
    }

    fn attach(&self, cx: &mut Context<Self>) {
        let actions: WeakEntity<SubmoduleActions> = cx.weak_entity();
        let handles = self.handles.clone();
        let mut set: Vec<(&str, CommandHandler)> = Vec::new();

        // A handler for a command on the submodule the detail shows: `blocked` says why not.
        fn target_handler(
            actions: &WeakEntity<SubmoduleActions>,
            handles: &Handles,
            blocked: impl Fn(&Handles, Option<&SubmoduleEntry>, &App) -> Option<String> + Clone + 'static,
            run: impl Fn(&mut SubmoduleActions, SubmoduleEntry, &mut Context<SubmoduleActions>) + 'static,
        ) -> CommandHandler {
            let (actions, execute_handles) = (actions.clone(), handles.clone());
            let (when_handles, when) = (handles.clone(), blocked.clone());
            let (reason_handles, reason) = (handles.clone(), blocked);
            CommandHandler::new(move |_, cx| {
                let Some(entry) = execute_handles.detail_target(cx) else { return };
                actions.update(cx, |actions, cx| run(actions, entry, cx)).ok();
            })
            .when(move |cx| when(&when_handles, None, cx).is_none())
            .disabled_reason(move |cx| reason(&reason_handles, None, cx))
        }
        // A handler that needs no submodule.
        fn plain_handler(
            actions: &WeakEntity<SubmoduleActions>,
            handles: &Handles,
            blocked: impl Fn(&Handles, &App) -> Option<String> + Clone + 'static,
            run: impl Fn(&mut SubmoduleActions, &mut Context<SubmoduleActions>) + 'static,
        ) -> CommandHandler {
            let actions = actions.clone();
            let (when_handles, when) = (handles.clone(), blocked.clone());
            let (reason_handles, reason) = (handles.clone(), blocked);
            CommandHandler::new(move |_, cx| {
                actions.update(cx, |actions, cx| run(actions, cx)).ok();
            })
            .when(move |cx| when(&when_handles, cx).is_none())
            .disabled_reason(move |cx| reason(&reason_handles, cx))
        }

        set.push((
            ids::OPEN,
            target_handler(&actions, &handles, Handles::open_blocked, |actions, entry, cx| actions.open(&entry, cx)),
        ));
        set.push((
            ids::BACK_TO_SUPERPROJECT,
            plain_handler(&actions, &handles, Handles::back_blocked, |actions, cx| actions.back(cx)),
        ));
        set.push((
            ids::INITIALIZE,
            target_handler(&actions, &handles, Handles::initialize_blocked, |actions, entry, cx| {
                actions.initialize(vec![entry], cx).detach()
            }),
        ));
        set.push((
            ids::INITIALIZE_ALL,
            plain_handler(&actions, &handles, Handles::initialize_all_blocked, |actions, cx| {
                let entries: Vec<SubmoduleEntry> = actions
                    .handles
                    .list
                    .read(cx)
                    .entries()
                    .iter()
                    .filter(|entry| !entry.is_initialized() && !entry.linked)
                    .cloned()
                    .collect();
                actions.initialize(entries, cx).detach()
            }),
        ));
        set.push((
            ids::UPDATE_ALL,
            plain_handler(&actions, &handles, Handles::update_all_blocked, |actions, cx| {
                actions.update_all(cx).detach()
            }),
        ));
        set.push((
            ids::CHECK_OUT_RECORDED,
            target_handler(
                &actions,
                &handles,
                |handles, entry, cx| handles.move_blocked(entry, false, cx),
                |actions, entry, cx| actions.check_out(&entry, false, cx).detach(),
            ),
        ));
        set.push((
            ids::PULL_LATEST,
            target_handler(
                &actions,
                &handles,
                |handles, entry, cx| handles.move_blocked(entry, true, cx),
                |actions, entry, cx| actions.check_out(&entry, true, cx).detach(),
            ),
        ));
        set.push((
            ids::STAGE_POINTER,
            target_handler(&actions, &handles, Handles::stage_blocked, |actions, entry, cx| {
                actions.stage_pointer(&entry, cx).detach()
            }),
        ));
        set.push((
            ids::SYNC_URL,
            target_handler(&actions, &handles, Handles::sync_blocked, |actions, entry, cx| {
                actions.sync_url(&entry, cx).detach()
            }),
        ));
        set.push((
            ids::ADD,
            plain_handler(&actions, &handles, Handles::add_blocked, |actions, cx| actions.add(cx).detach()),
        ));
        set.push((
            ids::REMOVE,
            target_handler(&actions, &handles, Handles::remove_blocked, |actions, entry, cx| {
                actions.remove(&entry, cx).detach()
            }),
        ));
        self.commands.update(cx, |commands, cx| {
            for (id, handler) in set {
                commands.set_handler(id, handler, cx);
            }
        });
    }

    /// Labels name the submodule and the commit: "Open web", "Check out the recorded a1b2c3d4", "Pull latest from main".
    fn refresh_commands(&self, cx: &mut Context<Self>) {
        let (labels, back) = {
            let list = self.handles.list.read(cx);
            let entry = if list.detail_visible() { list.target().cloned() } else { None };
            let branch = entry.as_ref().and_then(|entry| list.declared_branch(&entry.path)).map(str::to_string);
            let labels = [
                (
                    ids::OPEN,
                    entry.as_ref().map_or_else(|| "Open".to_string(), |entry| format!("Open {}", entry.name())),
                ),
                (
                    ids::CHECK_OUT_RECORDED,
                    match &entry {
                        Some(entry) if !entry.recorded.is_empty() => {
                            format!("Check out the recorded {}", short(&entry.recorded))
                        }
                        _ => "Check out recorded".to_string(),
                    },
                ),
                (
                    ids::PULL_LATEST,
                    match branch {
                        Some(branch) => format!("Pull latest from {branch}"),
                        None => "Pull latest".to_string(),
                    },
                ),
                (
                    ids::SYNC_URL,
                    entry
                        .as_ref()
                        .map_or_else(|| "Sync URL".to_string(), |entry| format!("Sync the URL of {}", entry.name())),
                ),
                (
                    ids::REMOVE,
                    entry
                        .as_ref()
                        .map_or_else(|| "Remove submodule…".to_string(), |entry| format!("Remove {}…", entry.name())),
                ),
            ];
            let back = match self.handles.workspace.read(cx).session().and_then(|session| session.superproject.as_ref())
            {
                Some(superproject) => format!("Back to {}", superproject.name()),
                None => "Back".to_string(),
            };
            (labels, back)
        };
        self.commands.update(cx, |commands, cx| {
            for (id, label) in &labels {
                commands.set_label(id, label, cx);
            }
            commands.set_label(ids::BACK_TO_SUPERPROJECT, &back, cx);
            for id in ids::ALL {
                commands.refresh(id, cx);
            }
        });
    }

    // ------------------------------------------------------------------ open and back

    /// Opens the submodule's checkout through the normal open path; Back returns to the list if it came from there.
    pub fn open(&mut self, entry: &SubmoduleEntry, cx: &mut Context<Self>) {
        let Some(session) = self.handles.workspace.read(cx).session().cloned() else { return };
        if !entry.is_initialized() || self.operations.read(cx).is_writing() {
            return;
        }
        let from_list = self.handles.list.read(cx).is_open();
        self.return_to = Some(ReturnTo { superproject: session.checkout_path(), path: entry.path.clone(), from_list });
        let directory = entry.directory.clone();
        self.handles.workspace.update(cx, |workspace, cx| workspace.open(&directory, cx));
    }

    /// "Back to platform": opens the superproject; the submodule's row is selected in its list.
    pub fn back(&mut self, cx: &mut Context<Self>) {
        let Some(superproject) =
            self.handles.workspace.read(cx).session().and_then(|session| session.superproject.clone())
        else {
            return;
        };
        if self.operations.read(cx).is_writing() {
            return;
        }
        let worktree = superproject.worktree.to_string_lossy().into_owned();
        let from_list = self
            .return_to
            .as_ref()
            .filter(|known| PathKeys::same(Some(&known.superproject), Some(&worktree)))
            .is_some_and(|known| known.from_list);
        self.return_to = Some(ReturnTo { superproject: worktree, path: superproject.path.clone(), from_list });
        let target = superproject.worktree.clone();
        self.handles.workspace.update(cx, |workspace, cx| workspace.open(&target, cx));
    }

    /// After an open: back in the superproject, the list shows again (if Open came from it) with the submodule selected.
    fn return_to_list(&mut self, cx: &mut Context<Self>) {
        let Some(back) = self.return_to.as_ref() else { return };
        let Some(session) = self.handles.workspace.read(cx).session().cloned() else { return };
        if !PathKeys::same(Some(&session.checkout_path()), Some(&back.superproject)) {
            // The submodule itself opened: keep the way back.
            if let Some(parent) = &session.superproject
                && PathKeys::same(Some(&parent.worktree.to_string_lossy()), Some(&back.superproject))
            {
                return;
            }
            self.return_to = None;
            return;
        }
        let Some(back) = self.return_to.take() else { return };
        // Opening a clean submodule may have shown History; the list is in the Changes tab.
        if back.from_list {
            self.handles.list.update(cx, |list, cx| {
                list.open_list(cx);
                list.select_in_list(&back.path, cx);
            });
        }
    }

    /// A submodule was just added and the list arrived: show it, selected.
    fn select_added(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.select_when_listed.take() else { return };
        self.handles.list.update(cx, |list, cx| {
            if list.entries().iter().any(|entry| entry.path == path) {
                list.open_list(cx);
                list.select_in_list(&path, cx);
            }
        });
    }

    // ------------------------------------------------------------------ writes

    /// Initializes `entries`: clone and check out the recorded commits (Cancel while data moves).
    pub fn initialize(&mut self, entries: Vec<SubmoduleEntry>, cx: &mut Context<Self>) -> Task<bool> {
        let Some(session) = self.handles.workspace.read(cx).session().cloned() else { return Task::ready(false) };
        if entries.is_empty()
            || session.write_blocked(WriteKind::InitializeSubmodules).is_some()
            || self.operations.read(cx).is_writing()
        {
            return Task::ready(false);
        }
        let paths: Vec<String> = entries.iter().map(|entry| entry.path.clone()).collect();
        let noun = if paths.len() == 1 { paths[0].clone() } else { format!("{} submodules", group(paths.len())) };
        let notice = format!("Initialized {noun}");
        self.write(
            &session,
            format!("Initializing {noun}…"),
            format!("Initializing {noun}"),
            true,
            move |git, location, progress, cancel| git.initialize_submodules(location, &paths, progress, cancel),
            notice,
            cx,
        )
    }

    /// Check out the recorded commit, or (`latest`) the latest commit of the branch the submodule follows. Asks first
    /// when the submodule has changes inside or commits on no branch that the move would leave behind.
    pub fn check_out(&mut self, entry: &SubmoduleEntry, latest: bool, cx: &mut Context<Self>) -> Task<bool> {
        let Some(session) = self.handles.workspace.read(cx).session().cloned() else { return Task::ready(false) };
        let entry = self.handles.resolve(Some(entry), cx).unwrap_or_else(|| entry.clone());
        if !entry.is_initialized()
            || self.handles.move_blocked(Some(&entry), latest, cx).is_some()
            || self.operations.read(cx).is_writing()
        {
            return Task::ready(false);
        }
        let recorded = short(&entry.recorded).to_string();
        let branch = self.handles.list.read(cx).declared_branch(&entry.path).map(str::to_string);
        let risks = self.handles.risks(&entry, cx);
        let unknown = self.handles.unknown_risk(&entry, cx);
        let unreferenced = self.handles.unreferenced(&entry, cx);
        let dialog = (!risks.is_empty() || unknown).then(|| {
            let target = if latest {
                format!("the latest commit of {}", branch.as_deref().unwrap_or("the branch it follows"))
            } else {
                format!("the recorded commit {recorded}")
            };
            let mut message = format!("{} moves to {target}, detached.", entry.name());
            if !risks.is_empty() {
                message.push_str("\n\n");
                message.push_str(&risks.join("\n"));
            }
            if unknown {
                message.push_str("\n\n");
                message.push_str(REFLOG_NOTE);
            }
            ConfirmationDialog::new(
                if latest {
                    format!("Pull the latest {}?", entry.name())
                } else {
                    format!("Check out the recorded commit in {}?", entry.name())
                },
                message,
                Some(SharedString::from(entry.path.clone())),
                if latest { "Pull latest".to_string() } else { format!("Check out {recorded}") },
                // Unread as well as positive counts ask first: an unknown may hide commits.
                unreferenced.is_none_or(|lost| lost.is_none_or(|lost| lost > 0)),
            )
        });
        let completion = dialog.map(|dialog| {
            let dialog = cx.new(|_| dialog);
            self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog, cx))
        });
        cx.spawn(async move |this, cx| {
            if let Some(completion) = completion
                && !(completion.await
                    && this.update(cx, |this, cx| this.can_still_write(&session, cx)).unwrap_or(false))
            {
                return false;
            }
            let Ok(write) = this.update(cx, |this, cx| {
                let name = entry.name().to_string();
                let path = entry.path.clone();
                if latest {
                    this.write(
                        &session,
                        format!("Pulling the latest {name}…"),
                        format!("Pulling the latest {name}"),
                        true,
                        move |git, location, progress, cancel| {
                            git.check_out_latest_submodule(location, &path, progress, cancel)
                        },
                        format!(
                            "{name} is at the latest {} · stage it to record it",
                            branch.as_deref().unwrap_or("commit")
                        ),
                        cx,
                    )
                } else {
                    this.write(
                        &session,
                        format!("Checking out {recorded} in {name}…"),
                        format!("Checking out {recorded} in {name}"),
                        true,
                        move |git, location, progress, cancel| {
                            git.check_out_recorded_submodules(location, std::slice::from_ref(&path), progress, cancel)
                        },
                        format!("{name} is at the recorded commit {recorded}"),
                        cx,
                    )
                }
            }) else {
                return false;
            };
            write.await
        })
    }

    /// "Update all": every initialized submodule to its recorded commit; asks first when any would move.
    pub fn update_all(&mut self, cx: &mut Context<Self>) -> Task<bool> {
        let Some(session) = self.handles.workspace.read(cx).session().cloned() else { return Task::ready(false) };
        if self.handles.update_all_blocked(cx).is_some() || self.operations.read(cx).is_writing() {
            return Task::ready(false);
        }
        let moving: Vec<SubmoduleEntry> = self
            .handles
            .list
            .read(cx)
            .entries()
            .iter()
            .filter(|entry| entry.is_initialized() && !at_recorded(entry))
            .cloned()
            .collect();
        let dialog = (!moving.is_empty()).then(|| {
            let listed: Vec<&str> = moving.iter().take(5).map(|entry| entry.path.as_str()).collect();
            let more = if moving.len() > 5 { format!(" and {} more", group(moving.len() - 5)) } else { String::new() };
            let names = format!("{}{more}", listed.join(", "));
            let mut risks: Vec<String> = Vec::new();
            for entry in &moving {
                for risk in self.handles.risks(entry, cx) {
                    if !risks.contains(&risk) {
                        risks.push(risk);
                    }
                }
            }
            if moving.iter().any(|entry| self.handles.unknown_risk(entry, cx))
                && !risks.iter().any(|r| r == REFLOG_NOTE)
            {
                risks.push(REFLOG_NOTE.to_string());
            }
            let one = moving.len() == 1;
            let mut message = format!(
                "{} to the commit the superproject records, detached.",
                if one { "This submodule moves" } else { "These submodules move" }
            );
            if !risks.is_empty() {
                message.push_str("\n\n");
                message.push_str(&risks.join("\n"));
            }
            let destructive = moving
                .iter()
                .any(|entry| self.handles.unreferenced(entry, cx).is_none_or(|lost| lost.is_none_or(|lost| lost > 0)));
            ConfirmationDialog::new(
                if one {
                    "Check out the recorded commit?".to_string()
                } else {
                    format!("Check out the recorded commits in {} submodules?", group(moving.len()))
                },
                message,
                Some(SharedString::from(names)),
                if one {
                    "Update 1 submodule".to_string()
                } else {
                    format!("Update {} submodules", group(moving.len()))
                },
                destructive,
            )
        });
        let completion = dialog.map(|dialog| {
            let dialog = cx.new(|_| dialog);
            self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog, cx))
        });
        cx.spawn(async move |this, cx| {
            if let Some(completion) = completion
                && !(completion.await
                    && this.update(cx, |this, cx| this.can_still_write(&session, cx)).unwrap_or(false))
            {
                return false;
            }
            let Ok(write) = this.update(cx, |this, cx| {
                this.write(
                    &session,
                    "Updating submodules…".to_string(),
                    "Updating submodules".to_string(),
                    true,
                    |git, location, progress, cancel| {
                        git.check_out_recorded_submodules(location, &[], progress, cancel)
                    },
                    "Every initialized submodule is at its recorded commit".to_string(),
                    cx,
                )
            }) else {
                return false;
            };
            write.await
        })
    }

    /// Stages the submodule's new commit (`git add`), as the row's stage button does.
    pub fn stage_pointer(&mut self, entry: &SubmoduleEntry, cx: &mut Context<Self>) -> Task<bool> {
        let Some(row) = self.handles.pointer_row(entry, cx) else { return Task::ready(false) };
        self.changes_actions.update(cx, |actions, cx| actions.stage(&[row], cx))
    }

    pub fn sync_url(&mut self, entry: &SubmoduleEntry, cx: &mut Context<Self>) -> Task<bool> {
        let Some(session) = self.handles.workspace.read(cx).session().cloned() else { return Task::ready(false) };
        if self.handles.sync_blocked(Some(entry), cx).is_some() || self.operations.read(cx).is_writing() {
            return Task::ready(false);
        }
        let (name, path) = (entry.name().to_string(), entry.path.clone());
        self.write(
            &session,
            format!("Syncing the URL of {name}…"),
            format!("Syncing the URL of {name}"),
            false,
            move |git, location, _, _| git.sync_submodule_url(location, &path).map(|()| Vec::new()),
            format!("{name}'s URL now matches .gitmodules"),
            cx,
        )
    }

    /// "Add submodule…": the dialog (URL, folder, branch), then `git submodule add` with Git's progress and Cancel while
    /// data moves. The list then shows it, selected; the new submodule and `.gitmodules` are staged.
    pub fn add(&mut self, cx: &mut Context<Self>) -> Task<bool> {
        let Some(session) = self.handles.workspace.read(cx).session().cloned() else { return Task::ready(false) };
        let Some(worktree) = session.location.worktree_path.clone() else { return Task::ready(false) };
        if self.handles.add_blocked(cx).is_some() || self.operations.read(cx).is_writing() {
            return Task::ready(false);
        }
        let listed: HashSet<String> =
            self.handles.list.read(cx).entries().iter().map(|entry| entry.path.clone()).collect();
        let dialog =
            cx.new(|_| AddSubmoduleDialog::new(&session.repository_name(), &worktree.to_string_lossy(), listed));
        let completion = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        cx.spawn(async move |this, cx| {
            if !completion.await {
                return false;
            }
            let Ok(Some((url, path, branch))) = this.update(cx, |this, cx| {
                if !this.can_still_write(&session, cx) {
                    return None;
                }
                let dialog = dialog.read(cx);
                let path = dialog.relative_path().ok()?;
                Some((dialog.url_text(), path, dialog.branch_text()))
            }) else {
                return false;
            };
            let Ok(write) = this.update(cx, |this, cx| {
                let (work_path, notice) = (path.clone(), format!("Added {path} · commit to record it"));
                this.write(
                    &session,
                    format!("Adding {path}…"),
                    format!("Adding {path}"),
                    true,
                    move |git, location, progress, cancel| {
                        git.add_submodule(
                            location,
                            &url,
                            &work_path,
                            (!branch.is_empty()).then_some(branch.as_str()),
                            progress,
                            cancel,
                        )
                    },
                    notice,
                    cx,
                )
            }) else {
                return false;
            };
            let ok = write.await;
            if ok {
                this.update(cx, |this, cx| {
                    if this.same_checkout(&session, cx) {
                        this.select_when_listed = Some(path);
                    }
                })
                .ok();
            }
            ok
        })
    }

    /// "Remove submodule…": a destructive confirmation naming the path (Cancel is the default, the changes inside it are
    /// counted), then `git submodule deinit --force` and `git rm`; the removal is staged.
    pub fn remove(&mut self, entry: &SubmoduleEntry, cx: &mut Context<Self>) -> Task<bool> {
        let Some(session) = self.handles.workspace.read(cx).session().cloned() else { return Task::ready(false) };
        let entry = self.handles.resolve(Some(entry), cx).unwrap_or_else(|| entry.clone());
        if self.handles.remove_blocked(Some(&entry), cx).is_some() || self.operations.read(cx).is_writing() {
            return Task::ready(false);
        }
        let location = session.location.clone();
        let (name, ignored) = (entry.name().to_string(), entry.is_initialized());
        let dialog = cx.new(|_| {
            let mut dialog = ConfirmationDialog::new(
                format!("Remove the submodule {name}?"),
                removal_message("Counting what changed inside it…", ignored),
                Some(SharedString::from(entry.path.clone())),
                "Remove",
                true,
            );
            dialog.waiting = true;
            dialog
        });
        // The files the person agrees to, as they are now; the engine looks again before it removes anything.
        let agreed = Rc::new(RefCell::new(LostWithSubmodule::default()));
        dialog.update(cx, |dialog, cx| {
            let (git, location, path) = (session.git.clone(), session.location.clone(), entry.path.clone());
            let (told, inside) = (agreed.clone(), entry.path.clone());
            let _handled = dialog.load_behind(
                "Counting what changed inside…",
                move |_| async move { git.lost_with_submodule(&location, &path) },
                move |dialog, lost, cx| {
                    if !lost.large.is_empty() {
                        dialog.target = Some(SharedString::from(large_files(&inside, &lost.large)));
                    }
                    dialog.message = removal_message(&lost_files(lost.changed, &lost.large), ignored).into();
                    told.replace(lost);
                    dialog.waiting = false;
                    cx.notify();
                },
                move |dialog, _, cx| {
                    let unknown =
                        "What changed inside it could not be counted; if there is anything, the removal stops.";
                    dialog.message = removal_message(unknown, ignored).into();
                    dialog.waiting = false;
                    cx.notify();
                },
                cx,
            );
        });
        // What stays is read beside the count and holds nothing back: the commits are not lost with the removal.
        let cancel = Cancel::new();
        let given_up = CancelOnDrop(cancel.clone());
        let stays = {
            let (git, location, path) = (session.git.clone(), session.location.clone(), entry.path.clone());
            let read = cx.background_spawn(crate::threading::guarded_read(async move {
                git.stays_with_submodule(&location, &path, KEPT_LIMIT, &cancel)
            }));
            let dialog = dialog.downgrade();
            let checkout = session.checkout_path();
            cx.spawn(async move |_, cx| {
                let stays = read.await;
                let _ = dialog.update(cx, |dialog, cx| {
                    stays_answered(dialog, stays, &checkout);
                    cx.notify();
                });
            })
        };
        let completion = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog, cx));
        let path = entry.path.clone();
        cx.spawn(async move |this, cx| {
            let accepted = completion.await;
            // closing the dialog ends the reading
            drop((stays, given_up));
            if !(accepted && this.update(cx, |this, cx| this.can_still_write(&session, cx)).unwrap_or(false)) {
                return false;
            }
            let agreed = agreed.take();
            let Ok(write) = this.update(cx, |this, cx| {
                let (work_path, notice) = (path.clone(), format!("Removed {path} · commit to record it"));
                this.write(
                    &session,
                    format!("Removing {path}…"),
                    format!("Removing {path}"),
                    false,
                    move |git, _, _, _| git.remove_submodule(&location, &work_path, &agreed),
                    notice,
                    cx,
                )
            }) else {
                return false;
            };
            write.await
        })
    }

    // ------------------------------------------------------------------ shared write path

    fn same_checkout(&self, before: &WorkspaceSession, cx: &App) -> bool {
        self.handles
            .workspace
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

    fn show_notice(&self, notice: String, cx: &mut Context<Self>) {
        self.operations.update(cx, |tracker, cx| tracker.show_notice(Some(SharedString::from(notice)), Vec::new(), cx));
    }

    /// One exclusive write through the tracker, with Git's progress in the status row and, for a transfer
    /// (`may_prompt`), Cancel while data moves (Core says when the write must finish); then a background refresh (after
    /// a failure too: a stopped update may have moved some submodules). A local write (Sync URL, Remove) has nothing to
    /// cancel once it runs. When large files or a clone need an answer (a sign-in, a server nobody has trusted yet, a
    /// passphrase) it is asked for and `work` runs again: what it had done already it finds done. What `work` answers
    /// is said after `notice`: the write is done, and the person should know it.
    #[allow(clippy::too_many_arguments)]
    fn write(
        &mut self,
        session: &Rc<WorkspaceSession>,
        text: String,
        subject: String,
        may_prompt: bool,
        work: impl Fn(&Git, &RepositoryLocation, Option<&dyn Fn(Progress)>, &Cancel) -> anyhow::Result<Vec<String>>
        + Send
        + Sync
        + 'static,
        notice: String,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let (git, location) = (session.git.clone(), session.location.clone());
        let session = session.clone();
        let options = if may_prompt { OperationOptions::TRANSFER } else { OperationOptions::UNCANCELLABLE_WRITE };
        let clock = self.handles.workspace.read(cx).clock().clone();
        let tracker = self.operations.clone();
        let started = tracker.update(cx, |tracker, cx| {
            let started = tracker.start(text.clone(), options, cx);
            if let Err(error) = &started {
                tracker.report_error(OperationError::from_error(error, Some(&text)), cx);
            }
            started
        });
        let Ok(handle) = started else { return Task::ready(false) };
        if !may_prompt {
            handle.enter_finishing(None);
        }
        let flow = self
            .title
            .upgrade()
            .and_then(|title| title.read(cx).actions().cloned())
            .map(|actions| actions.read(cx).sign_in_flow(&git));
        let done = Some(SharedString::from(notice.clone()));
        let attempt = Arc::new(move |handle: OperationHandle| {
            let cancel = handle.cancel().clone();
            let progress = GitOperationProgress::new(&*clock, handle, &subject, may_prompt, may_prompt, None);
            work(&git, &location, Some(&|value| progress.report(value)), &cancel)
        });
        cx.spawn(async move |this, cx| {
            let still_valid = {
                let (this, session) = (this.clone(), session.clone());
                move |cx: &mut AsyncApp| this.update(cx, |this, cx| this.same_checkout(&session, cx)).unwrap_or(false)
            };
            let asked = run_asking(flow, tracker, handle, done, &still_valid, attempt, cx).await;
            let ok = asked.value.is_some();
            this.update(cx, |this, cx| {
                if asked.checkout_changed {
                    this.show_notice(CHECKOUT_CHANGED.to_string(), cx);
                } else if let Some(notes) = asked.value.filter(|notes| !notes.is_empty()) {
                    this.show_notice(format!("{notice}. {}", notes.join(" ")), cx);
                } else if let Some(warning) = asked.warning {
                    this.show_notice(warning, cx);
                }
                if this.same_checkout(&session, cx) {
                    this.handles.workspace.update(cx, |workspace, cx| workspace.refresh(true, cx));
                }
            })
            .ok();
            ok
        })
    }
}

/// Up to how many commits and stashes the removal's question counts.
const KEPT_LIMIT: usize = 1000;

/// Puts the answer about what stays under the question's message, which the count of the changes writes: neither of the
/// two takes the other's words away, in whichever order they arrive. A refusal of the core is shown whole.
fn stays_answered(dialog: &mut ConfirmationDialog, stays: anyhow::Result<StaysWithSubmodule>, checkout: &str) {
    dialog.also_whole = None;
    dialog.also = match stays {
        Ok(stays) => staying(&stays, |directory| directory.to_string()).map(|(head, whole)| {
            let (_, said) = staying(&stays, |directory| inside_checkout(directory, checkout)).unwrap_or_default();
            if said != whole {
                dialog.also_whole = Some(whole);
            }
            (head, said)
        }),
        Err(error) => Some(("Where its commits stay could not be read:".into(), format!("{error:#}").into())),
    };
}

/// A folder as the question names it: from the checkout down where it is inside it, otherwise whole.
fn inside_checkout(directory: &str, checkout: &str) -> String {
    match std::path::Path::new(directory).strip_prefix(checkout) {
        Ok(rest) if !rest.as_os_str().is_empty() => rest.to_string_lossy().into_owned(),
        _ => directory.to_string(),
    }
}

/// Why Initialize and Remove leave a submodule alone whose folder is reached through a link.
fn left_alone(entry: &SubmoduleEntry) -> String {
    format!("{}'s folder is reached through a link and is left alone", entry.name())
}

/// What the question before a removal says under its message about the repositories that stay: a sentence, and a line
/// or two for each.
fn staying(stays: &StaysWithSubmodule, named: impl Fn(&str) -> String) -> Option<(SharedString, SharedString)> {
    if stays.repositories.is_empty() {
        return None;
    }
    let head = match stays.until_the_worktree_is_removed {
        true => "The commits stay until this worktree is removed, in:",
        false => "The commits stay, in:",
    };
    let lines: Vec<String> = stays.repositories.iter().map(|repository| staying_line(repository, &named)).collect();
    Some((head.into(), lines.join("\n").into()))
}

fn staying_line(repository: &StayingRepository, named: impl Fn(&str) -> String) -> String {
    let directory = named(&crate::workflow::display(&repository.directory));
    let kept = match &repository.kept {
        Err(reason) => return format!("{directory}\n  could not be counted: {reason}"),
        Ok(kept) => kept,
    };
    let number = |count: AtMost| format!("{}{}", if count.more { "more than " } else { "" }, group(count.number));
    let one = |count: AtMost| count.number == 1 && !count.more;
    let none = |count: AtMost| count.number == 0 && !count.more;
    let mut parts = Vec::new();
    if !none(kept.commits) {
        let noun = if one(kept.commits) { "commit" } else { "commits" };
        parts.push(format!("{} {noun} on no remote branch", number(kept.commits)));
    }
    if !none(kept.stashes) {
        let noun = if one(kept.stashes) { "stash" } else { "stashes" };
        parts.push(format!("{} {noun}", number(kept.stashes)));
    }
    if parts.is_empty() {
        parts.push("every commit is on a remote branch".to_string());
    }
    format!("{directory}\n  {}", parts.join(", "))
}

/// The text of the question before a removal; `lost` is what is known about the changes inside.
fn removal_message(lost: &str, ignored: bool) -> String {
    let lost = if lost.is_empty() { String::new() } else { format!(" {lost}") };
    let ignored = if ignored { " Files in it that Git ignores are deleted too." } else { "" };
    format!(
        "Its files are deleted from this checkout and the removal is staged with .gitmodules; commit to record it.{lost}\
         {ignored} Its repository stays under .git/modules, so its commits stay."
    )
}

fn lost_files(changed: usize, large: &[String]) -> String {
    let changed = match changed {
        0 => String::new(),
        1 => "Its 1 changed file inside is discarded.".to_string(),
        many => format!("Its {} changed files inside are discarded.", group(many)),
    };
    let large = match large.len() {
        0 => return changed,
        1 => "The content of the Git LFS file below is only in this folder and is lost.".to_string(),
        many => format!("The content of the {} Git LFS files below is only in this folder and is lost.", group(many)),
    };
    if changed.is_empty() { large } else { format!("{changed} {large}") }
}

/// The LFS files whose content goes, for the question's box: one a line, with the submodule's folder.
fn large_files(submodule: &str, files: &[String]) -> String {
    let mut lines: Vec<String> = files.iter().take(NAMED_LARGE).map(|file| format!("{submodule}/{file}")).collect();
    if files.len() > NAMED_LARGE {
        lines.push(format!("and {} more", group(files.len() - NAMED_LARGE)));
    }
    lines.join("\n")
}

/// How many of the LFS files the question names, as many as Skip does.
const NAMED_LARGE: usize = 5;

/// The checkout is at the commit the superproject records (an unknown HEAD is not).
fn at_recorded(entry: &SubmoduleEntry) -> bool {
    entry.head.as_deref().is_some_and(|head| head.eq_ignore_ascii_case(&entry.recorded))
}

impl Handles {
    /// The submodule a command acts on: the entry given (the list's latest read of its path), else the one the detail
    /// shows.
    fn resolve(&self, entry: Option<&SubmoduleEntry>, cx: &App) -> Option<SubmoduleEntry> {
        let list = self.list.read(cx);
        match entry {
            Some(entry) => {
                Some(list.entries().iter().find(|listed| listed.path == entry.path).unwrap_or(entry).clone())
            }
            None => Self::detail_target_in(list),
        }
    }

    fn detail_target(&self, cx: &App) -> Option<SubmoduleEntry> {
        Self::detail_target_in(self.list.read(cx))
    }

    fn detail_target_in(list: &SubmodulesWorkflow) -> Option<SubmoduleEntry> {
        if list.detail_visible() { list.target().cloned() } else { None }
    }

    fn checkout_blocked(&self, cx: &App) -> Option<String> {
        match self.workspace.read(cx).session() {
            None => Some("Open a repository first".into()),
            Some(session) if session.location.is_bare => Some("A bare repository has no submodules checked out".into()),
            Some(_) => None,
        }
    }

    /// As `checkout_blocked`, for a command that writes: a repository the built-in engine only reads offers none.
    fn write_blocked(&self, write: WriteKind, cx: &App) -> Option<String> {
        self.checkout_blocked(cx).or_else(|| self.workspace.read(cx).write_blocked(write))
    }

    /// A merge, rebase, cherry-pick or revert is in progress in the superproject: finish it before moving submodules.
    fn operation_blocked(&self, cx: &App) -> Option<String> {
        self.workspace
            .read(cx)
            .session()?
            .status
            .operation
            .as_ref()
            .map(|operation| format!("{operation}. Finish it first"))
    }

    fn open_blocked(&self, entry: Option<&SubmoduleEntry>, cx: &App) -> Option<String> {
        self.checkout_blocked(cx).or_else(|| match self.resolve(entry, cx) {
            None => Some("Select a submodule".into()),
            Some(entry) if !entry.is_initialized() => {
                Some(format!("Initialize {} first: its files are not checked out", entry.name()))
            }
            Some(_) => None,
        })
    }

    fn initialize_blocked(&self, entry: Option<&SubmoduleEntry>, cx: &App) -> Option<String> {
        self.write_blocked(WriteKind::InitializeSubmodules, cx).or_else(|| match self.resolve(entry, cx) {
            None => Some("Select a submodule".into()),
            Some(entry) if entry.linked => Some(left_alone(&entry)),
            Some(entry) if entry.is_initialized() => Some(format!("{} is initialized", entry.name())),
            Some(entry) if entry.directory.as_os_str().is_empty() => {
                Some(format!("{} is no longer in the index", entry.name()))
            }
            Some(_) => None,
        })
    }

    fn move_blocked(&self, entry: Option<&SubmoduleEntry>, latest: bool, cx: &App) -> Option<String> {
        let write = if latest { WriteKind::CheckOutLatestSubmodule } else { WriteKind::CheckOutRecordedSubmodules };
        self.write_blocked(write, cx).or_else(|| self.operation_blocked(cx)).or_else(|| match self.resolve(entry, cx) {
            None => Some("Select a submodule".into()),
            Some(entry) if !entry.is_initialized() => Some(format!("Initialize {} first", entry.name())),
            Some(entry) if entry.head.is_none() => {
                Some(format!("{}'s checked-out commit is unknown: open it to see its state", entry.name()))
            }
            Some(entry) if !latest && at_recorded(&entry) => {
                Some(format!("{} is at the recorded commit", entry.name()))
            }
            Some(_) => None,
        })
    }

    fn stage_blocked(&self, entry: Option<&SubmoduleEntry>, cx: &App) -> Option<String> {
        self.write_blocked(WriteKind::Stage, cx).or_else(|| match self.resolve(entry, cx) {
            None => Some("Select a submodule".into()),
            Some(entry) if self.pointer_row(&entry, cx).is_none() => {
                Some(format!("{} has no new commit to stage", entry.name()))
            }
            Some(_) => None,
        })
    }

    fn update_all_blocked(&self, cx: &App) -> Option<String> {
        self.write_blocked(WriteKind::CheckOutRecordedSubmodules, cx).or_else(|| self.operation_blocked(cx)).or_else(
            || {
                (!self.list.read(cx).entries().iter().any(SubmoduleEntry::is_initialized))
                    .then(|| "No submodule is initialized".to_string())
            },
        )
    }

    fn initialize_all_blocked(&self, cx: &App) -> Option<String> {
        self.write_blocked(WriteKind::InitializeSubmodules, cx).or_else(|| {
            let list = self.list.read(cx);
            (!list.can_initialize_all()).then(|| match list.entries().iter().find(|entry| entry.linked) {
                Some(entry) if list.not_initialized() == 1 => left_alone(entry),
                Some(_) => "Every submodule left to initialize is reached through a link".to_string(),
                None => "Every submodule is initialized".to_string(),
            })
        })
    }

    fn sync_blocked(&self, entry: Option<&SubmoduleEntry>, cx: &App) -> Option<String> {
        self.write_blocked(WriteKind::SyncSubmoduleUrl, cx).or_else(|| match self.resolve(entry, cx) {
            None => Some("Select a submodule".into()),
            Some(entry) if !entry.is_initialized() => Some(format!("Initialize {} first", entry.name())),
            Some(_) => None,
        })
    }

    fn back_blocked(&self, cx: &App) -> Option<String> {
        self.workspace
            .read(cx)
            .session()
            .is_none_or(|session| session.superproject.is_none())
            .then(|| "This repository is not a submodule".to_string())
    }

    fn add_blocked(&self, cx: &App) -> Option<String> {
        self.write_blocked(WriteKind::AddSubmodule, cx).or_else(|| self.operation_blocked(cx)).or_else(|| {
            self.workspace
                .read(cx)
                .session()
                .is_none_or(|session| session.status.head.is_none())
                .then(|| "Commit once before adding a submodule".to_string())
        })
    }

    fn remove_blocked(&self, entry: Option<&SubmoduleEntry>, cx: &App) -> Option<String> {
        self.write_blocked(WriteKind::RemoveSubmodule, cx).or_else(|| self.operation_blocked(cx)).or_else(|| match self
            .resolve(entry, cx)
        {
            None => Some("Select a submodule".into()),
            Some(entry) if entry.linked => Some(left_alone(&entry)),
            Some(entry) if entry.directory.as_os_str().is_empty() => {
                Some(format!("{} is no longer in the index", entry.name()))
            }
            // Removing deletes its files: "not read" must not pass for "nothing inside" (the scan reads each
            // initialized submodule behind the status, and a read that failed leaves no count).
            Some(entry) if entry.is_initialized() && self.inside_count(&entry, cx).is_none() => Some(format!(
                "What changed inside {} is not read yet, and removing it discards that. Refresh (F5) and try again.",
                entry.name()
            )),
            Some(_) => None,
        })
    }

    /// The unstaged Changes row that stages the submodule's new commit, if any.
    fn pointer_row(&self, entry: &SubmoduleEntry, cx: &App) -> Option<Arc<FileItem>> {
        self.changes
            .read(cx)
            .unstaged()
            .iter()
            .find(|item| item.path == entry.path && item.is_submodule() && item.can_stage())
            .cloned()
    }

    /// How many changes the scan found inside the submodule (`None`: not read).
    fn inside_count(&self, entry: &SubmoduleEntry, cx: &App) -> Option<usize> {
        let session = self.workspace.read(cx).session()?;
        self.scan.read(cx).inside_counts_for(&session.location).get(&entry.path).copied()
    }

    /// Changes inside (from the scan) and commits on no branch (when the detail read them), in words.
    fn risks(&self, entry: &SubmoduleEntry, cx: &App) -> Vec<String> {
        let mut risks = Vec::with_capacity(2);
        let name = entry.name();
        let status_says_inside = || {
            self.workspace.read(cx).session().is_some_and(|session| {
                session.status.changes.iter().any(|change| change.path == entry.path && change.changed_inside)
            })
        };
        match self.inside_count(entry, cx) {
            Some(inside) if inside > 0 => risks.push(format!(
                "{name} has {} inside: they are kept, or nothing is changed if the other commit changes the same files.",
                if inside == 1 { "1 change".to_string() } else { format!("{} changes", group(inside)) }
            )),
            _ if status_says_inside() => risks.push(format!(
                "{name} has changes inside: they are kept, or nothing is changed if the other commit changes the same files."
            )),
            _ => {}
        }
        match self.unreferenced(entry, cx) {
            Some(Some(lost)) if lost > 0 => risks.push(format!(
                "{} checked out in {name} {} on no branch and will be left behind; Git's reflog keeps {} for a while.",
                if lost == 1 { "1 commit".to_string() } else { format!("{} commits", group(lost)) },
                if lost == 1 { "is" } else { "are" },
                if lost == 1 { "it" } else { "them" }
            )),
            // An unreadable count must not read as "none would be lost".
            Some(None) => risks.push(format!(
                "{name} has commits checked out on no branch that could not be counted; moving away may leave some \
                 behind. Git's reflog keeps them for a while."
            )),
            _ => {}
        }
        risks
    }

    /// The commits on no branch the detail read for this checkout: `None` when not read, `Some(None)` when Git could
    /// not count them.
    fn unreferenced(&self, entry: &SubmoduleEntry, cx: &App) -> Option<Option<usize>> {
        let list = self.list.read(cx);
        let target = list.target()?;
        let same_head = match (&target.head, &entry.head) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            (None, None) => true,
            _ => false,
        };
        if target.path == entry.path && same_head { list.target_unreferenced() } else { None }
    }

    /// A detached checkout away from the recorded commit whose commits on no branch were not counted yet.
    fn unknown_risk(&self, entry: &SubmoduleEntry, cx: &App) -> bool {
        entry.branch.is_none() && entry.head.is_some() && !at_recorded(entry) && self.unreferenced(entry, cx).is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_names_the_large_files_that_are_nowhere_else() {
        let said = |changed: usize, large: &[&str]| {
            lost_files(changed, &large.iter().map(|path| path.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(said(0, &[]), "");
        assert_eq!(said(2, &[]), "Its 2 changed files inside are discarded.");
        assert_eq!(said(0, &["a.bin"]), "The content of the Git LFS file below is only in this folder and is lost.");
        assert_eq!(
            said(1, &["a", "b", "c", "d"]),
            "Its 1 changed file inside is discarded. The content of the 4 Git LFS files below is only in this folder \
             and is lost."
        );
        let files: Vec<String> = (1..=7).map(|number| format!("{number}.bin")).collect();
        assert_eq!(large_files("lib", &files[..2]), "lib/1.bin\nlib/2.bin");
        assert_eq!(large_files("lib", &files), "lib/1.bin\nlib/2.bin\nlib/3.bin\nlib/4.bin\nlib/5.bin\nand 2 more");
    }

    #[test]
    fn a_folder_inside_the_checkout_is_named_from_it_down() {
        assert_eq!(inside_checkout("/w/app/.git/modules/libs/api", "/w/app"), ".git/modules/libs/api");
        assert_eq!(inside_checkout("/w/app-2/.git/modules/api", "/w/app"), "/w/app-2/.git/modules/api");
        assert_eq!(
            inside_checkout("/w/main/.git/worktrees/x/modules/api", "/w/x"),
            "/w/main/.git/worktrees/x/modules/api"
        );
        assert_eq!(inside_checkout("/w/app", "/w/app"), "/w/app");
    }

    #[test]
    fn a_refusal_about_what_stays_is_not_lost_when_the_count_ends_after_it() {
        let mut dialog = ConfirmationDialog::new("Remove?", removal_message("Counting…", true), None, "Remove", true);
        stays_answered(&mut dialog, Err(anyhow::anyhow!("the folder is a link; nothing was changed")), "");
        // the count, second: it writes the message anew
        dialog.message = removal_message("Its 1 changed file inside is discarded.", true).into();
        let (head, words) = dialog.also.expect("the refusal is still there");
        assert_eq!(head.as_ref(), "Where its commits stay could not be read:");
        assert_eq!(words.as_ref(), "the folder is a link; nothing was changed");
    }
}
