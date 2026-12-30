//! Port of `Workflow/ChangesActions.cs`.
//!
//! The Changes writes and their commands: stage and unstage (one file, the selection, a whole section), commit, undo of
//! the latest commit, the section selection commands, the expanded editor and the identity picker. Every write is one
//! exclusive operation that must finish (no Cancel), is followed by a background refresh that never clears an error,
//! and moves the selection to the next sensible file. UI thread.
//!
//! Deviations:
//! - An entity, `ChangesActions`; each action returns the GPUI `Task` of the C# `Task<bool>` (`true`: the write
//!   succeeded). A dialog opens in the same frame as its action; the rest follows when it closes.
//! - Handlers take no parameter (`CommandHandler`), so the C# commands that read their parameter act on the
//!   selection: Stage and Unstage ("the row's own button") on its primary file, and the section commands (Select all,
//!   Clear selection, Invert selection) on the selection's section. The views call `stage`, `unstage` and the
//!   workflow's `select_all(section)` … directly for the row buttons and the section menus, with `file_stage_reason`
//!   and `section_*` for their tooltips and enabled states.
//! - C# commits through Core's tracked overload with no progress sink; here that is `commit` with a sink that drops the
//!   reports (the tracked path keeps a failing hook's output in the error's details).
//! - `UndoCommitDialog` (History's dialog, shared) is ported with this file (`undo_commit_dialog.rs`). The messages
//!   `BLOCKED_BY_WRITE` and `CHECKOUT_CHANGED` are `HeaderActions`' (`crate::header`).
//! - New: line staging. `lines` holds the lines picked in the Changes comparison (`LineStaging`); Stage and Unstage
//!   selected lines, Stage and Unstage hunk and Clear line selection are its commands, and `apply_lines` its write
//!   (`Git::apply_lines`), through the same tracker path as the file writes.
//! - New: in a sparse checkout the built-in engine asks before a file in conflict that is not there is recorded as
//!   deleted (`ask_record_deleted`).
//! - New: "Delete file…" and "Discard changes…", with their question and Undo (`discard`).

mod discard;
pub use discard::discard_question_sample;

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{AppContext as _, AsyncApp, Context, Entity, SharedString, Subscription, Task, WeakEntity};
use sgd_core::{
    Cancel, Change, Git, Identity, Progress, RepositoryLocation, StageDeletes, UndoCommitResult, UndoLeavesOut,
    WriteKind, stage_deletes,
};

use super::cherry_pick_actions::lost_files;
use super::line_staging::WriteSelection;
use super::{
    AfterWrite, ChangeSection, ChangeSelection, ChangesEvent, ChangesWorkflow, CommitEditorDialog, FileItem,
    LineAction, LineStaging, LineStagingEvent, UndoCommitDialog, WorkspaceController, WorkspaceSession, WorkspaceView,
};
use crate::commands::{CommandHandler, CommandRegistry, changes_commands};
use crate::dialogs::{Completion, DialogService};
use crate::header::{CHECKOUT_CHANGED, noted};
use crate::operations::{Beside, GitOperationProgress, OperationHandle, OperationOptions, OperationTracker};
use crate::settings::PathKeys;
use crate::shell::{ComposerEvent, ComposerViewModel};

#[derive(Clone, Copy, PartialEq, Eq)]
enum LineScope {
    Single,
    Selected,
    Hunk,
}

/// What one attempt to undo the latest commit came to.
enum Undo {
    Done(UndoCommitResult),
    /// Nothing changed: in this sparse checkout the next commit would lack these files, which the person has to agree to.
    Ask(UndoLeavesOut),
}

/// C#: `ChangesActions`.
pub struct ChangesActions {
    workspace: Entity<WorkspaceController>,
    operations: Entity<OperationTracker>,
    changes: Entity<ChangesWorkflow>,
    composer: Entity<ComposerViewModel>,
    commands: Entity<CommandRegistry>,
    dialogs: Entity<DialogService>,
    lines: Entity<LineStaging>,
    _subscriptions: Vec<Subscription>,
}

/// The options of a stage or a commit: it may start while large files come for another operation.
fn writing(can_cancel: bool, what: Beside) -> OperationOptions {
    if can_cancel { OperationOptions::WRITE.beside(what) } else { OperationOptions::UNCANCELLABLE_WRITE.beside(what) }
}

impl ChangesActions {
    pub fn new(
        workspace: Entity<WorkspaceController>,
        operations: Entity<OperationTracker>,
        composer: Entity<ComposerViewModel>,
        commands: Entity<CommandRegistry>,
        dialogs: Entity<DialogService>,
        cx: &mut Context<Self>,
    ) -> Self {
        let changes = workspace.read(cx).changes().clone();
        let lines = {
            let (workspace, comparison) = (workspace.clone(), changes.read(cx).comparison().clone());
            cx.new(|cx| LineStaging::new(workspace, comparison, cx))
        };
        let subscriptions = vec![
            cx.observe(&lines, |this, _, cx| this.refresh_line_commands(cx)),
            cx.subscribe(&lines, |this, _, event: &LineStagingEvent, cx| match event {
                LineStagingEvent::Blocked(reason) => this.show_notice(reason.clone(), cx),
            }),
            cx.subscribe(&changes, |this, _, _: &ChangesEvent, cx| this.refresh_selection_commands(cx)),
            cx.subscribe(&composer, |this, _, event: &ComposerEvent, cx| {
                if *event == ComposerEvent::CommitStateChanged {
                    this.refresh_commit_commands(cx);
                }
            }),
        ];
        let this =
            Self { workspace, operations, changes, composer, commands, dialogs, lines, _subscriptions: subscriptions };
        this.attach(cx);
        this.refresh_selection_commands(cx);
        this.refresh_commit_commands(cx);
        this.refresh_line_commands(cx);
        this
    }

    /// The lines picked in the Changes comparison.
    pub fn lines(&self) -> &Entity<LineStaging> {
        &self.lines
    }

    // ------------------------------------------------------------------ line staging

    /// Stages (or, for a staged file, unstages) the picked lines of the Changes comparison, or every change of hunk
    /// `hunk`. The file stays selected (in the list it is still in), the comparison is read again and keeps its
    /// viewport, and the selection of lines is cleared.
    pub fn apply_lines(&mut self, hunk: Option<usize>, cx: &mut Context<Self>) -> Task<bool> {
        let Some(selection) = self.lines.read(cx).write_selection(hunk) else { return Task::ready(false) };
        self.write_lines(selection, cx)
    }

    /// Keyboard, checkbox, hunk and direct writes share one tracker and refresh. Recheck the
    /// active request in case a navigation started while a number was pressed or a menu was open.
    fn write_lines(&mut self, selection: WriteSelection, cx: &mut Context<Self>) -> Task<bool> {
        let workspace = self.workspace.read(cx);
        let Some(session) = workspace.session().cloned() else { return Task::ready(false) };
        let comparison = self.changes.read(cx).comparison();
        let current = comparison.read(cx);
        let lines = self.lines.read(cx);
        let (Some(shown), Ok(action)) = (current.document(), lines.action()) else { return Task::ready(false) };
        if self.operations.read(cx).holds_off(Beside::Stage).is_some()
            || workspace.is_opening()
            || workspace.active_comparison(cx) != *comparison
            || !current.is_current()
            || !lines.is_for(&shown.document)
            || current.checkout().map(|location| &location.git_directory) != Some(&session.location.git_directory)
        {
            return Task::ready(false);
        }
        let request = shown.request.clone();
        let path = request.path.clone();
        let section = if action == LineAction::Stage { ChangeSection::Unstaged } else { ChangeSection::Staged };
        let doc = shown.document.clone();
        let clear_selection = !matches!(selection, WriteSelection::One(_));
        let noun = match &selection {
            WriteSelection::One(_) | WriteSelection::Picked(_, 1) => "1 line".to_string(),
            WriteSelection::Picked(_, count) => format!("{} lines", super::group(*count)),
            WriteSelection::Hunk(_) => "hunk".to_string(),
        };
        let verb = if action == LineAction::Stage { "Staging" } else { "Unstaging" };
        let text = format!("{verb} {noun} of {}…", name(&path));
        // The same file stays selected: in the list it was in while it still has changes there, else in the other.
        let select: AfterWrite = Box::new(move |unstaged, staged| {
            let (same, other) =
                if section == ChangeSection::Unstaged { (unstaged, staged) } else { (staged, unstaged) };
            let found =
                same.iter().find(|item| item.path == path).or_else(|| other.iter().find(|item| item.path == path));
            ChangeSelection::single(found.or(unstaged.first()).or(staged.first()))
        });
        let write = self.write(
            &session,
            text,
            Some(Beside::Stage),
            move |git, location| git.apply_lines(&location, &request, &selection.collect(&doc)),
            Some(select),
            cx,
        );
        cx.spawn(async move |this, cx| {
            let ok = write.await.is_some();
            if ok && clear_selection {
                this.update(cx, |this, cx| this.lines.update(cx, |lines, cx| lines.clear(cx))).ok();
            }
            ok
        })
    }

    /// The line commands follow the picked lines and the comparison: Stage or Unstage shows for the list the file is
    /// in. Labels stay fixed (the bar counts the lines), so a drag along the gutter changes the registry only when a
    /// command's state does.
    fn refresh_line_commands(&self, cx: &mut Context<Self>) {
        let unstaging = self.lines.read(cx).side() == LineAction::Unstage;
        self.commands.update(cx, |commands, cx| {
            for (id, visible) in [
                (changes_commands::STAGE_LINE, !unstaging),
                (changes_commands::UNSTAGE_LINE, unstaging),
                (changes_commands::STAGE_LINES, !unstaging),
                (changes_commands::STAGE_HUNK, !unstaging),
                (changes_commands::UNSTAGE_LINES, unstaging),
                (changes_commands::UNSTAGE_HUNK, unstaging),
            ] {
                commands.set_visible(id, visible, cx);
            }
            for id in [
                changes_commands::STAGE_LINE,
                changes_commands::UNSTAGE_LINE,
                changes_commands::STAGE_LINES,
                changes_commands::UNSTAGE_LINES,
                changes_commands::STAGE_HUNK,
                changes_commands::UNSTAGE_HUNK,
                changes_commands::CLEAR_LINES,
            ] {
                commands.refresh(id, cx);
            }
        });
    }

    /// Why the line command cannot run now, or None when it can.
    fn line_command_reason(lines: &LineStaging, action: LineAction, scope: LineScope) -> Option<String> {
        let side = if action == LineAction::Stage { "an unstaged" } else { "a staged" };
        match lines.action() {
            Err(reason) if !reason.is_empty() => Some(reason.to_string()),
            Err(_) => Some(format!("Select {side} file to pick its lines")),
            Ok(current) if current != action => Some(format!("Select {side} file to pick its lines")),
            Ok(_) if scope == LineScope::Single && lines.target_line().is_none() => {
                Some("Choose a changed line".into())
            }
            Ok(_) if scope == LineScope::Hunk && lines.target_hunk().is_none() => {
                Some("Point at a hunk in the comparison".to_string())
            }
            Ok(_) if scope == LineScope::Selected && lines.count() == 0 => {
                Some("Select lines first using the checkboxes beside their numbers".to_string())
            }
            Ok(_) => None,
        }
    }

    // ------------------------------------------------------------------ staging

    /// Stages `items` (unstaged rows: modified, untracked, deleted, renamed, conflicted).
    pub fn stage(&mut self, items: &[Arc<FileItem>], cx: &mut Context<Self>) -> Task<bool> {
        self.move_files(ChangeSection::Unstaged, items, cx)
    }

    /// Unstages `items` (staged rows; conflicts are never in the staged list).
    pub fn unstage(&mut self, items: &[Arc<FileItem>], cx: &mut Context<Self>) -> Task<bool> {
        self.move_files(ChangeSection::Staged, items, cx)
    }

    /// The changes a stage or unstage passes to Git (unique, conflicts excluded from an unstage, and a submodule whose
    /// only change is inside its own checkout excluded from a stage: Git has nothing to record for it here).
    pub fn changes_for(from: ChangeSection, items: &[Arc<FileItem>]) -> Vec<Change> {
        let mut seen = HashSet::new();
        items
            .iter()
            .filter(|item| {
                item.change.is_some()
                    && item.staged == (from == ChangeSection::Staged)
                    && !(from == ChangeSection::Staged && item.is_conflict())
                    && item.can_stage()
            })
            .filter_map(|item| item.change.clone())
            .filter(|change| seen.insert(change.path.clone()))
            .collect()
    }

    /// Why the unstaged `items` give Git nothing to stage, or `None` when some can be staged: only submodules with
    /// changes inside them (or nothing at all, `empty`).
    pub fn nothing_to_stage(items: &[Arc<FileItem>], empty: &str) -> Option<String> {
        if items.is_empty() {
            Some(empty.to_string())
        } else if items.iter().any(|item| !item.staged && item.can_stage()) {
            None
        } else if items.len() == 1 || items[0].write_blocked.is_some() {
            Some(items[0].stage_blocked_reason())
        } else {
            Some(
                "Nothing to stage: these submodules' changes are inside them. Open a submodule to commit its changes \
                 there."
                    .to_string(),
            )
        }
    }

    /// Space or Enter on a row the Stage button is disabled for: the notice says why. C#: `ExplainNothingToStage`
    /// (on `ChangesWorkflow`; here with the actions, which own the operation tracker).
    pub fn explain_nothing_to_stage(&self, item: &FileItem, cx: &mut Context<Self>) {
        self.show_notice(item.stage_blocked_reason(), cx);
    }

    /// The row's own Stage button is disabled for this row (a submodule with only inner changes): the reason.
    pub fn file_stage_reason(item: &FileItem) -> Option<String> {
        (!item.can_stage()).then(|| item.stage_blocked_reason())
    }

    /// Why `items` can't be staged or unstaged in this repository, or `None`.
    fn rows_blocked(items: &[Arc<FileItem>]) -> Option<String> {
        items.iter().find_map(|item| item.write_blocked).map(str::to_string)
    }

    fn move_files(&mut self, from: ChangeSection, items: &[Arc<FileItem>], cx: &mut Context<Self>) -> Task<bool> {
        self.move_agreed(from, items, None, cx)
    }

    /// `move_files`; `agreed`: the deletions the person has said yes to.
    fn move_agreed(
        &mut self,
        from: ChangeSection,
        items: &[Arc<FileItem>],
        agreed: Option<StageDeletes>,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let changes = Self::changes_for(from, items);
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(false) };
        if changes.is_empty() || self.operations.read(cx).holds_off(Beside::Stage).is_some() {
            return Task::ready(false);
        }
        let workflow = self.changes.read(cx);
        let before = workflow.list_of(from).clone();
        let moved: HashSet<String> = changes.iter().map(|change| change.path.clone()).collect();
        let primary = workflow.selected().map(|item| item.path.clone());
        let staging = from == ChangeSection::Unstaged;
        let noun = match changes.as_slice() {
            [only] => name(&only.path).to_string(),
            _ => format!("{} files", super::group(changes.len())),
        };
        let text = if staging { format!("Staging {noun}…") } else { format!("Unstaging {noun}…") };
        // Set when nothing was done because a question comes first: the selection stays then.
        let asked: Arc<AtomicBool> = Arc::default();
        let asking = asked.clone();
        let selection = workflow.selection().clone();
        let select: AfterWrite = Box::new(move |unstaged, staged| {
            if asking.load(Ordering::SeqCst) {
                ChangeSelection::restore(&selection, unstaged, staged)
            } else {
                ChangeSelection::after_move(from, &before, &moved, primary.as_deref(), unstaged, staged)
            }
        });
        // The built-in engine stops a large selection between two files; a Git program cannot be stopped half-way.
        let cancellable = session.git.is_native();
        let items = items.to_vec();
        let clock = self.workspace.read(cx).clock().clone();
        let said = format!("Staging {noun}");
        let write = self.write_with(
            &session,
            text,
            writing(cancellable, Beside::Stage),
            move |git, location, handle| {
                let cancel = handle.cancel();
                if !staging {
                    return git.unstage_cancellable(&location, &changes, cancel).map(|()| None);
                }
                handle.say_when_cancelled("Cancelled. Nothing was staged.");
                // (the row changes only where contents of Git LFS files are stored)
                let progress = GitOperationProgress::new(&*clock, handle.clone(), &said, false, false, None);
                let report = |value: Progress| progress.report(value);
                match git.stage_with_progress(&location, &changes, agreed.as_ref(), Some(&report), cancel) {
                    Ok(()) => Ok(None),
                    // nothing was staged: the person decides
                    Err(error) => match stage_deletes(&error) {
                        Some(question) => {
                            asked.store(true, Ordering::SeqCst);
                            Ok(Some((question.to_string(), question.clone())))
                        }
                        None => Err(error),
                    },
                }
            },
            Some(select),
            cx,
        );
        cx.spawn(async move |this, cx| match write.await {
            None => false,
            Some(None) => true,
            Some(Some((said, question))) => Self::ask_record_deleted(this, session, items, said, question, cx).await,
        })
    }

    /// In a sparse checkout: files in conflict that are not there are recorded as deleted when they are marked as
    /// resolved. After a yes the same files are staged, with what was shown; the engine asks again if they are others.
    async fn ask_record_deleted(
        this: WeakEntity<Self>,
        session: Rc<WorkspaceSession>,
        items: Vec<Arc<FileItem>>,
        said: String,
        question: StageDeletes,
        cx: &mut AsyncApp,
    ) -> bool {
        let message = said.split("\n\t").next().unwrap_or_default().to_string();
        let title = match question.files.len() {
            1 => "Record the missing file as deleted?",
            _ => "Record missing files as deleted?",
        };
        let files = SharedString::from(lost_files(&question.files));
        let shown = this.update(cx, |this, cx| {
            this.dialogs
                .update(cx, |dialogs, cx| dialogs.confirm(title, message, Some(files), "Record as deleted", true, cx))
        });
        let Ok(shown) = shown else { return false };
        if !shown.await {
            return false;
        }
        let again = this.update(cx, |this, cx| {
            let same =
                this.workspace.read(cx).session().is_some_and(|current| {
                    PathKeys::same(Some(&current.checkout_path()), Some(&session.checkout_path()))
                });
            if !same || this.operations.read(cx).holds_off(Beside::Stage).is_some() {
                this.show_notice(CHECKOUT_CHANGED.to_string(), cx);
                return None;
            }
            Some(this.move_agreed(ChangeSection::Unstaged, &items, Some(question), cx))
        });
        match again {
            Ok(Some(again)) => again.await,
            _ => false,
        }
    }

    // ------------------------------------------------------------------ commit

    /// Commits the staged files with the composer's message and identity. The draft is cleared only if it was not
    /// edited while the commit ran; hook output of a failure is in the error's details.
    pub fn commit(&mut self, cx: &mut Context<Self>) -> Task<bool> {
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(false) };
        if !self.composer.read(cx).can_commit(cx) || self.operations.read(cx).holds_off(Beside::Commit).is_some() {
            return Task::ready(false);
        }
        let key = session.location.git_directory.to_string_lossy().into_owned();
        let (submitted, revision, identity) = {
            let composer = self.composer.read(cx);
            (
                composer.message().to_string(),
                composer.draft_revision(),
                composer.identity().override_identity.clone().map(Identity::from),
            )
        };
        let message = submitted.trim().to_string();
        let selection = self.changes.read(cx).selection().clone();
        // The button reads "Committing…" until the write is done.
        self.composer.update(cx, |composer, cx| composer.set_committing(true, cx));
        let select: AfterWrite = Box::new(move |unstaged, staged| {
            if selection.section() == ChangeSection::Unstaged && !selection.is_empty() {
                ChangeSelection::restore(&selection, unstaged, staged)
            } else {
                ChangeSelection::single(unstaged.first().or(staged.first()))
            }
        });
        let write_message = message.clone();
        let (drafts, draft_key, draft) = (self.composer.read(cx).drafts().clone(), key.clone(), submitted.clone());
        // What was on the screen at the click: a merge or a branch that changed since refuses the commit.
        let seen = session.status.clone();
        // A Git program's commit cannot be stopped once it runs. The built-in engine's can, up to the moment its branch
        // moves, so Cancel is offered while its hooks run (a cancelled commit leaves the staged files and the draft).
        let cancellable = session.git.is_native();
        let write = self.write_with(
            &session,
            "Committing…".to_string(),
            writing(cancellable, Beside::Commit),
            move |git, location, handle| {
                // Core's tracked commit: a stopped Git's lock files are reported.
                let cancel = if cancellable { handle.cancel().clone() } else { Cancel::new() };
                let report = handle.signing_progress("Committing…");
                let notes =
                    git.commit_as_seen(&location, &write_message, identity.as_ref(), &seen, Some(&report), &cancel)?;
                // The message is used up. Said here too, for when the app quits now: it would come back at the next start
                // and be committed twice.
                drafts.remove_if_is(&draft_key, &draft);
                if handle.app_quits() {
                    drafts.flush();
                }
                Ok((git.resolve_tip(&location)?, notes))
            },
            Some(select),
            cx,
        );
        cx.spawn(async move |this, cx| {
            let result = write.await;
            this.update(cx, |this, cx| {
                this.composer.update(cx, |composer, cx| composer.set_committing(false, cx));
                let Some((tip, notes)) = result else { return false };
                this.composer.update(cx, |composer, cx| composer.clear_submitted_draft(&key, &submitted, revision, cx));
                let still_open = this.workspace.read(cx).session().is_some_and(|current| {
                    PathKeys::same(Some(&current.location.git_directory.to_string_lossy()), Some(&key))
                });
                if let Some(tip) = tip.as_ref().filter(|_| still_open) {
                    this.composer.update(cx, |composer, _| composer.set_recent_commit(Some(tip.clone())));
                }
                let summary = message.split('\n').next().unwrap_or("").trim();
                let notice = match tip.as_deref() {
                    Some(tip) if tip.len() >= 8 => format!("Committed {} · {summary}", &tip[..8]),
                    _ => format!("Committed · {summary}"),
                };
                let notice = if notes.is_empty() { notice } else { noted(&notice, &notes) };
                this.show_notice(notice, cx);
                true
            })
            .unwrap_or(false)
        })
    }

    // ------------------------------------------------------------------ undo

    /// Undoes the latest commit after a confirmation naming it: the working files are kept; with a clean index the
    /// changes go to Unstaged, otherwise the existing staging is kept and the commit's changes join it. The message
    /// returns to the composer (when it is empty).
    pub fn undo(&mut self, cx: &mut Context<Self>) -> Task<bool> {
        let composer = self.composer.read(cx);
        let Some(commit) = composer.pending_commit().cloned() else { return Task::ready(false) };
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(false) };
        let Some(branch) = session.status.branch.clone() else { return Task::ready(false) };
        if !composer.can_undo(cx) {
            return Task::ready(false);
        }
        let stays_staged = self.changes.read(cx).has_staged();
        let key = session.location.git_directory.to_string_lossy().into_owned();
        let keeps_draft = composer.has_draft(&key);
        // The same confirmation as History's "Undo commit", with the exact placement (the composer knows the index).
        let dialog = cx.new(|_| {
            UndoCommitDialog::new(
                commit.commit.clone(),
                branch.clone(),
                Some(format!(
                    "The files in this checkout are not changed: {}",
                    if stays_staged {
                        "its changes are staged together with the files already staged."
                    } else {
                        "its changes return to Unstaged."
                    }
                )),
                keeps_draft,
            )
        });
        let completion = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        let (git, location) = (session.git.clone(), session.location.clone());
        let upstream = session.status.upstream.clone();
        dialog.update(cx, |dialog, cx| dialog.read_published(git, location, upstream, cx));
        cx.spawn(async move |this, cx| {
            let confirmed = completion.await;
            let next = this
                .update(cx, |this, cx| {
                    let same_commit =
                        this.composer.read(cx).pending_commit().is_some_and(|pending| Arc::ptr_eq(pending, &commit));
                    let same_checkout = this
                        .workspace
                        .read(cx)
                        .session()
                        .is_some_and(|current| current.location.git_directory.to_string_lossy() == key.as_str());
                    (confirmed && same_commit && same_checkout)
                        .then(|| this.undo_commit(&session, branch, commit.commit.id.clone(), cx))
                })
                .ok()
                .flatten();
            match next {
                Some(task) => task.await,
                None => false,
            }
        })
    }

    /// The undo write itself, shared by the composer's strip and History's "Undo commit" (each confirms first): an
    /// uncancellable write through the tracker, then the lists re-read with the undone changes selected, the message
    /// back in the composer when it is empty, the Changes view, and the notice.
    pub fn undo_commit(
        &mut self,
        session: &Rc<WorkspaceSession>,
        branch: String,
        commit_id: String,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let key = session.location.git_directory.to_string_lossy().into_owned();
        let first = self.try_undo(session, branch.clone(), commit_id.clone(), None, cx);
        let session = session.clone();
        cx.spawn(async move |this, cx| {
            let mut attempt = first;
            let undone = loop {
                let asked = match attempt.await {
                    Some(Undo::Done(undone)) => break undone,
                    Some(Undo::Ask(asked)) => asked,
                    None => return false,
                };
                let Ok(confirmed) = this.update(cx, |this, cx| this.ask_to_leave_out(&asked, cx)) else { return false };
                if !confirmed.await {
                    return false;
                }
                let again = this.update(cx, |this, cx| {
                    let same_checkout = this
                        .workspace
                        .read(cx)
                        .session()
                        .is_some_and(|current| current.location.git_directory.to_string_lossy() == key.as_str());
                    same_checkout.then(|| this.try_undo(&session, branch.clone(), commit_id.clone(), Some(asked), cx))
                });
                let Ok(Some(again)) = again else { return false };
                attempt = again;
            };
            this.update(cx, |this, cx| {
                this.composer.update(cx, |composer, cx| {
                    composer.set_recent_commit(None);
                    composer.store_draft(&key, undone.message.trim_end(), true, cx);
                });
                if this.workspace.read(cx).view() != WorkspaceView::Changes {
                    this.workspace.update(cx, |workspace, cx| workspace.set_view(WorkspaceView::Changes, cx));
                }
                this.show_notice(
                    if undone.staged { "Commit undone · changes staged" } else { "Commit undone · changes unstaged" }
                        .to_string(),
                    cx,
                );
                this.composer.update(cx, |composer, cx| composer.request_message_focus(cx));
                true
            })
            .unwrap_or(false)
        })
    }

    /// Every file of the question is listed, however many; the list scrolls with the dialog.
    fn ask_to_leave_out(&mut self, asked: &UndoLeavesOut, cx: &mut Context<Self>) -> Completion {
        // The engine's text ends with the files, one per line: they go into the dialog's list.
        let text = asked.to_string();
        let message = text.split("\n\t").next().unwrap_or_default().to_string();
        let files = SharedString::from(asked.files.join("\n"));
        self.dialogs.update(cx, |dialogs, cx| {
            dialogs.confirm("Undo the latest commit?", message, Some(files), "Undo anyway", true, cx)
        })
    }

    fn try_undo(
        &mut self,
        session: &Rc<WorkspaceSession>,
        branch: String,
        commit_id: String,
        agreed: Option<UndoLeavesOut>,
        cx: &mut Context<Self>,
    ) -> Task<Option<Undo>> {
        let result: Arc<Mutex<Option<Undo>>> = Arc::default();
        let work_result = result.clone();
        // Where the undone changes are (staged or not), for the selection, which is picked after `result` is taken.
        let landed_staged: Arc<Mutex<Option<bool>>> = Arc::default();
        let select_staged = landed_staged.clone();
        let selection = self.changes.read(cx).selection().clone();
        let select: AfterWrite = Box::new(move |unstaged, staged| match *select_staged.lock().unwrap() {
            Some(is_staged) => {
                let landed = if is_staged { staged } else { unstaged };
                ChangeSelection::single(landed.first().or(unstaged.first()).or(staged.first()))
            }
            // (nothing changed: the selection stays)
            _ => ChangeSelection::restore(&selection, unstaged, staged),
        });
        let write = self.write(
            session,
            "Undoing the latest commit…".to_string(),
            None,
            move |git, location| {
                let undone = match git.undo_commit_agreed(&location, &branch, &commit_id, agreed.as_ref()) {
                    Ok(done) => {
                        *landed_staged.lock().unwrap() = Some(done.staged);
                        Undo::Done(done)
                    }
                    Err(error) => match sgd_core::undo_leaves_out(&error) {
                        Some(asked) => Undo::Ask(asked.clone()),
                        None => return Err(error),
                    },
                };
                *work_result.lock().unwrap() = Some(undone);
                Ok(())
            },
            Some(select),
            cx,
        );
        cx.spawn(async move |_, _| {
            write.await?;
            result.lock().unwrap().take()
        })
    }

    // ------------------------------------------------------------------ shared write path

    /// One exclusive, uncancellable write through the tracker, then a background refresh (after failure too: a failed
    /// write may have changed part of the index) that never clears an error or a notice. After success the next list
    /// update picks the selection with `select_after`. Resolves to the work's value, `None` when it failed.
    fn write<T: Send + 'static>(
        &mut self,
        session: &Rc<WorkspaceSession>,
        text: String,
        beside: Option<Beside>,
        work: impl FnOnce(Git, RepositoryLocation) -> anyhow::Result<T> + Send + 'static,
        select_after: Option<AfterWrite>,
        cx: &mut Context<Self>,
    ) -> Task<Option<T>> {
        // Local writes are atomic: no Cancel once started (the tracker shows the text after 150 ms).
        let work = move |git, location, _| work(git, location);
        let mut options = OperationOptions::UNCANCELLABLE_WRITE;
        options.beside = beside;
        self.write_with(session, text, options, work, select_after, cx)
    }

    /// `write`, where `cancellable` offers Cancel for as long as the work runs and hands the work its token: staging
    /// many files in process stops between two files and leaves nothing staged.
    fn write_with<T: Send + 'static>(
        &mut self,
        session: &Rc<WorkspaceSession>,
        text: String,
        options: OperationOptions,
        work: impl FnOnce(Git, RepositoryLocation, OperationHandle) -> anyhow::Result<T> + Send + 'static,
        select_after: Option<AfterWrite>,
        cx: &mut Context<Self>,
    ) -> Task<Option<T>> {
        let (git, location) = (session.git.clone(), session.location.clone());
        let key = location.git_directory.to_string_lossy().into_owned();
        let cancellable = options.can_cancel;
        let run = OperationTracker::run(&self.operations, text, options, None, cx, move |handle| {
            if !cancellable {
                handle.enter_finishing(None);
            }
            async move { work(git, location, handle) }
        });
        cx.spawn(async move |this, cx| {
            let result = run.await;
            this.update(cx, |this, cx| {
                let current = this.workspace.read(cx).session().is_some_and(|current| {
                    PathKeys::same(Some(&current.location.git_directory.to_string_lossy()), Some(&key))
                });
                if current {
                    if result.is_some()
                        && let Some(select) = select_after
                    {
                        this.changes.update(cx, |changes, _| changes.expect_after_write(select));
                    }
                    this.workspace.update(cx, |workspace, cx| workspace.refresh(true, cx));
                }
            })
            .ok();
            result
        })
    }

    fn show_notice(&self, notice: String, cx: &mut Context<Self>) {
        self.operations.update(cx, |tracker, cx| tracker.show_notice(Some(SharedString::from(notice)), Vec::new(), cx));
    }

    // ------------------------------------------------------------------ commands

    fn attach(&self, cx: &mut Context<Self>) {
        let actions: WeakEntity<ChangesActions> = cx.weak_entity();
        let (changes, composer) = (self.changes.clone(), self.composer.clone());
        let mut handlers: Vec<(&str, CommandHandler)> = Vec::new();

        // The direct target is independent of the checkbox selection and the hovered hunk.
        for (id, action, scope) in [
            (changes_commands::STAGE_LINE, LineAction::Stage, LineScope::Single),
            (changes_commands::UNSTAGE_LINE, LineAction::Unstage, LineScope::Single),
            (changes_commands::STAGE_LINES, LineAction::Stage, LineScope::Selected),
            (changes_commands::UNSTAGE_LINES, LineAction::Unstage, LineScope::Selected),
            (changes_commands::STAGE_HUNK, LineAction::Stage, LineScope::Hunk),
            (changes_commands::UNSTAGE_HUNK, LineAction::Unstage, LineScope::Hunk),
        ] {
            let (run, when, reason) = (actions.clone(), self.lines.clone(), self.lines.clone());
            handlers.push((
                id,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |actions, cx| {
                        let lines = actions.lines.read(cx);
                        let task = match scope {
                            LineScope::Single => {
                                let Some(id) = lines.target_line() else { return };
                                actions.write_lines(WriteSelection::One(id), cx)
                            }
                            LineScope::Selected => actions.apply_lines(None, cx),
                            LineScope::Hunk => {
                                let Some(hunk) = lines.target_hunk() else { return };
                                actions.apply_lines(Some(hunk), cx)
                            }
                        };
                        task.detach();
                    })
                    .ok();
                })
                .when(move |cx| Self::line_command_reason(when.read(cx), action, scope).is_none())
                .disabled_reason(move |cx| Self::line_command_reason(reason.read(cx), action, scope)),
            ));
        }
        {
            let (run, when) = (self.lines.clone(), self.lines.clone());
            handlers.push((
                changes_commands::CLEAR_LINES,
                CommandHandler::new(move |_, cx| run.update(cx, |lines, cx| lines.clear(cx)))
                    .when(move |cx| when.read(cx).count() > 0)
                    .disabled_reason(|_| Some("No lines are selected".to_string())),
            ));
        }

        // The row's own buttons act on the selection's primary file (see the module's deviations).
        {
            let (run, actions) = (changes.clone(), actions.clone());
            let (when, reason) = (self.workspace.clone(), self.workspace.clone());
            handlers.push((
                changes_commands::STAGE_FILE,
                CommandHandler::new(move |_, cx| {
                    let primary = run.read(cx).selected().cloned().filter(|item| !item.staged && item.can_stage());
                    if let Some(item) = primary {
                        actions.update(cx, |actions, cx| actions.stage(&[item], cx).detach()).ok();
                    }
                })
                .when(move |cx| when.read(cx).write_blocked(WriteKind::Stage).is_none())
                .disabled_reason(move |cx| reason.read(cx).write_blocked(WriteKind::Stage)),
            ));
        }
        {
            let (run, actions) = (changes.clone(), actions.clone());
            let (when, reason) = (self.workspace.clone(), self.workspace.clone());
            handlers.push((
                changes_commands::UNSTAGE_FILE,
                CommandHandler::new(move |_, cx| {
                    let primary = run.read(cx).selected().cloned().filter(|item| item.staged);
                    if let Some(item) = primary {
                        actions.update(cx, |actions, cx| actions.unstage(&[item], cx).detach()).ok();
                    }
                })
                .when(move |cx| when.read(cx).write_blocked(WriteKind::Unstage).is_none())
                .disabled_reason(move |cx| reason.read(cx).write_blocked(WriteKind::Unstage)),
            ));
        }
        {
            let (run, actions) = (changes.clone(), actions.clone());
            let (when, reason) = (changes.clone(), changes.clone());
            handlers.push((
                changes_commands::STAGE_SELECTED,
                CommandHandler::new(move |_, cx| {
                    let items = run.read(cx).selection().items().to_vec();
                    actions.update(cx, |actions, cx| actions.stage(&items, cx).detach()).ok();
                })
                .when(move |cx| {
                    let selection = when.read(cx).selection();
                    selection.section() == ChangeSection::Unstaged
                        && !selection.is_empty()
                        && Self::nothing_to_stage(selection.items(), "").is_none()
                })
                .disabled_reason(move |cx| {
                    let selection = reason.read(cx).selection();
                    if selection.section() == ChangeSection::Unstaged && !selection.is_empty() {
                        Self::nothing_to_stage(selection.items(), "Select unstaged files")
                    } else {
                        Some("Select unstaged files".to_string())
                    }
                }),
            ));
        }
        {
            let (run, actions) = (changes.clone(), actions.clone());
            let (when, reason) = (changes.clone(), changes.clone());
            handlers.push((
                changes_commands::UNSTAGE_SELECTED,
                CommandHandler::new(move |_, cx| {
                    let items = run.read(cx).selection().items().to_vec();
                    actions.update(cx, |actions, cx| actions.unstage(&items, cx).detach()).ok();
                })
                .when(move |cx| {
                    let selection = when.read(cx).selection();
                    selection.section() == ChangeSection::Staged
                        && !selection.is_empty()
                        && Self::rows_blocked(selection.items()).is_none()
                })
                .disabled_reason(move |cx| {
                    let selection = reason.read(cx).selection();
                    Self::rows_blocked(selection.items()).or_else(|| Some("Select staged files".to_string()))
                }),
            ));
        }
        {
            let (run, actions) = (changes.clone(), actions.clone());
            let workspace = self.workspace.clone();
            let (when, reason) = ((workspace.clone(), changes.clone()), (workspace, changes.clone()));
            handlers.push((
                changes_commands::DISCARD_SELECTED,
                CommandHandler::new(move |_, cx| {
                    let selection = run.read(cx).selection().clone();
                    actions
                        .update(cx, |actions, cx| actions.discard(selection.section(), selection.items(), cx).detach())
                        .ok();
                })
                .when(move |cx| Self::discard_blocked(when.0.read(cx), when.1.read(cx)).is_none())
                .disabled_reason(move |cx| Self::discard_blocked(reason.0.read(cx), reason.1.read(cx))),
            ));
        }
        {
            let (run, actions) = (changes.clone(), actions.clone());
            let (when, reason) = (changes.clone(), changes.clone());
            handlers.push((
                changes_commands::STAGE_ALL,
                CommandHandler::new(move |_, cx| {
                    let items = run.read(cx).unstaged().to_vec();
                    actions.update(cx, |actions, cx| actions.stage(&items, cx).detach()).ok();
                })
                .when(move |cx| Self::nothing_to_stage(when.read(cx).unstaged(), "").is_none())
                .disabled_reason(move |cx| Self::nothing_to_stage(reason.read(cx).unstaged(), "Nothing to stage")),
            ));
        }
        {
            let (run, actions) = (changes.clone(), actions.clone());
            let (when, reason) = (changes.clone(), changes.clone());
            handlers.push((
                changes_commands::UNSTAGE_ALL,
                CommandHandler::new(move |_, cx| {
                    let items = run.read(cx).staged().to_vec();
                    actions.update(cx, |actions, cx| actions.unstage(&items, cx).detach()).ok();
                })
                .when(move |cx| {
                    let changes = when.read(cx);
                    changes.has_staged() && Self::rows_blocked(changes.staged()).is_none()
                })
                .disabled_reason(move |cx| {
                    Self::rows_blocked(reason.read(cx).staged()).or_else(|| Some("Nothing staged".to_string()))
                }),
            ));
        }

        // The section commands act on the selection's section (the section menus call the workflow directly).
        {
            let (run, when) = (changes.clone(), changes.clone());
            handlers.push((
                changes_commands::SELECT_ALL,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |changes, cx| {
                        let section = changes.selection().section();
                        changes.select_all(section, cx)
                    })
                })
                .when(move |cx| {
                    let changes = when.read(cx);
                    let section = changes.selection().section();
                    ChangeSelection::can_select_all(section, changes.list_of(section), changes.selection())
                }),
            ));
        }
        {
            let (run, when) = (changes.clone(), changes.clone());
            handlers.push((
                changes_commands::CLEAR_SELECTION,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |changes, cx| {
                        let section = changes.selection().section();
                        changes.clear_selection(section, cx)
                    })
                })
                .when(move |cx| {
                    let changes = when.read(cx);
                    ChangeSelection::can_clear(changes.selection().section(), changes.selection())
                }),
            ));
        }
        {
            let (run, when) = (changes.clone(), changes.clone());
            handlers.push((
                changes_commands::INVERT_SELECTION,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |changes, cx| {
                        let section = changes.selection().section();
                        changes.invert_selection(section, cx)
                    })
                })
                .when(move |cx| {
                    let changes = when.read(cx);
                    !changes.list_of(changes.selection().section()).is_empty()
                }),
            ));
        }

        {
            let (run, when, reason) = (actions.clone(), composer.clone(), composer.clone());
            handlers.push((
                changes_commands::COMMIT,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |actions, cx| actions.commit(cx).detach()).ok();
                })
                .when(move |cx| when.read(cx).can_commit(cx))
                .disabled_reason(move |cx| reason.read(cx).commit_blocked_reason(cx)),
            ));
        }
        {
            let run = actions.clone();
            handlers.push((
                changes_commands::EXPAND_EDITOR,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |actions, cx| actions.show_editor(cx).detach()).ok();
                }),
            ));
        }
        {
            let run = composer.clone();
            handlers.push((
                changes_commands::CHOOSE_IDENTITY,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |composer, cx| composer.request_identity_picker(cx));
                }),
            ));
        }
        {
            let (run, when, reason) = (actions.clone(), composer.clone(), composer.clone());
            handlers.push((
                changes_commands::UNDO_LAST_COMMIT,
                CommandHandler::new(move |_, cx| {
                    run.update(cx, |actions, cx| actions.undo(cx).detach()).ok();
                })
                .when(move |cx| when.read(cx).can_undo(cx))
                .disabled_reason(move |cx| {
                    let composer = reason.read(cx);
                    composer.undo_not_offered(cx).or_else(|| {
                        Some(
                            if composer.has_pending_commit() {
                                "Wait for the running Git operation to finish"
                            } else {
                                "No local commit to undo"
                            }
                            .to_string(),
                        )
                    })
                }),
            ));
        }
        self.commands.update(cx, |commands, cx| {
            for (id, handler) in handlers {
                commands.set_handler(id, handler, cx);
            }
        });
    }

    fn show_editor(&mut self, cx: &mut Context<Self>) -> Task<()> {
        if self.workspace.read(cx).session().is_none() {
            return Task::ready(());
        }
        let composer = self.composer.clone();
        let dialog = cx.new(|cx| CommitEditorDialog::new(composer, cx));
        let completion = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog, cx));
        cx.spawn(async move |this, cx| {
            if completion.await {
                if let Ok(commit) = this.update(cx, |this, cx| this.commit(cx)) {
                    commit.await;
                }
            } else {
                this.update(cx, |this, cx| this.composer.update(cx, |composer, cx| composer.request_message_focus(cx)))
                    .ok();
            }
        })
    }

    /// The Commit tooltip names the staged files and the branch; the Undo state follows the strip and the index.
    fn refresh_commit_commands(&self, cx: &mut Context<Self>) {
        let description = self.composer.read(cx).commit_description(cx);
        self.commands.update(cx, |commands, cx| {
            commands.set_description(changes_commands::COMMIT, &description, cx);
            commands.refresh(changes_commands::COMMIT, cx);
            commands.refresh(changes_commands::UNDO_LAST_COMMIT, cx);
        });
    }

    fn refresh_selection_commands(&self, cx: &mut Context<Self>) {
        let workflow = self.changes.read(cx);
        let selection = workflow.selection();
        let in_unstaged = if selection.section() == ChangeSection::Unstaged {
            Self::changes_for(ChangeSection::Unstaged, selection.items()).len()
        } else {
            0
        };
        let in_staged = if selection.section() == ChangeSection::Staged {
            Self::changes_for(ChangeSection::Staged, selection.items()).len()
        } else {
            0
        };
        let discard_label = Self::discard_label(selection.section(), selection.items());
        let stage_label = ChangeSelection::count_label("Stage", in_unstaged);
        let unstage_label = ChangeSelection::count_label("Unstage", in_staged);
        // The shared context menu shows the action of the list the selection is in.
        let stage_visible = selection.is_empty() || selection.section() == ChangeSection::Unstaged;
        let unstage_visible = selection.is_empty() || selection.section() == ChangeSection::Staged;
        self.commands.update(cx, |commands, cx| {
            commands.set_label(changes_commands::STAGE_SELECTED, &stage_label, cx);
            commands.set_label(changes_commands::UNSTAGE_SELECTED, &unstage_label, cx);
            commands.set_label(changes_commands::DISCARD_SELECTED, &discard_label, cx);
            commands.set_visible(changes_commands::STAGE_SELECTED, stage_visible, cx);
            commands.set_visible(changes_commands::UNSTAGE_SELECTED, unstage_visible, cx);
            for id in [
                changes_commands::STAGE_SELECTED,
                changes_commands::UNSTAGE_SELECTED,
                changes_commands::DISCARD_SELECTED,
                changes_commands::STAGE_ALL,
                changes_commands::UNSTAGE_ALL,
                changes_commands::SELECT_ALL,
                changes_commands::CLEAR_SELECTION,
                changes_commands::INVERT_SELECTION,
                changes_commands::STAGE_FILE,
                changes_commands::UNSTAGE_FILE,
            ] {
                commands.refresh(id, cx);
            }
        });
    }
}

fn name(path: &str) -> &str {
    &path[path.rfind('/').map_or(0, |slash| slash + 1)..]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(path: &str, index: char, worktree: char, untracked: bool, unmerged: bool) -> Change {
        Change {
            path: path.into(),
            old_path: None,
            index_code: index,
            worktree_code: worktree,
            is_untracked: untracked,
            is_unmerged: unmerged,
            is_submodule: false,
            changed_inside: false,
            commit_moved: false,
            head_object: None,
            index_object: None,
        }
    }

    fn u(path: &str) -> Arc<FileItem> {
        Arc::new(FileItem::from_change(&change(path, '.', 'M', false, false), false))
    }

    fn s(path: &str) -> Arc<FileItem> {
        Arc::new(FileItem::from_change(&change(path, 'M', '.', false, false), true))
    }

    fn paths(changes: &[Change]) -> Vec<&str> {
        changes.iter().map(|change| change.path.as_str()).collect()
    }

    // C#: ChangeSelectionTests.Staging_passes_unique_changes_and_never_unstages_conflicts.
    #[test]
    fn staging_passes_unique_changes_and_never_unstages_conflicts() {
        let conflict = Arc::new(FileItem::from_change(&change("c.txt", 'U', 'U', false, true), false));
        let modified = u("m.txt");
        let untracked = Arc::new(FileItem::from_change(&change("new file.txt", '?', '?', true, false), false));
        let stage = ChangesActions::changes_for(
            ChangeSection::Unstaged,
            &[modified.clone(), untracked, conflict, modified.clone(), s("s.txt")],
        );
        assert_eq!(paths(&stage), ["m.txt", "new file.txt", "c.txt"]);

        let staged_conflict = Arc::new(FileItem::from_change(&change("c.txt", 'U', 'U', false, true), true));
        let unstage = ChangesActions::changes_for(ChangeSection::Staged, &[s("s.txt"), staged_conflict, modified]);
        assert_eq!(paths(&unstage), ["s.txt"]);
    }

    // C#: ChangeSelectionTests.Menu_labels_count_exactly.
    #[test]
    fn menu_labels_count_exactly() {
        for (verb, count, expected) in [
            ("Stage", 0, "Stage selected files"),
            ("Stage", 1, "Stage 1 file"),
            ("Unstage", 3, "Unstage 3 files"),
            ("Stage", 12, "Stage 12 files"),
        ] {
            assert_eq!(ChangeSelection::count_label(verb, count), expected);
        }
    }

    #[test]
    fn nothing_to_stage_says_why() {
        assert_eq!(ChangesActions::nothing_to_stage(&[], "Nothing to stage"), Some("Nothing to stage".into()));
        assert_eq!(ChangesActions::nothing_to_stage(&[u("a.txt")], "Nothing to stage"), None);
    }

    #[test]
    fn file_names_are_the_part_after_the_last_slash() {
        assert_eq!(name("docs/notes/README.md"), "README.md");
        assert_eq!(name("README.md"), "README.md");
    }
}
