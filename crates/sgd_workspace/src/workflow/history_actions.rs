//! Port of `Workflow/HistoryActions.cs`.
//!
//! The History and comparison commands: copy IDs, messages and details (history order), paging,
//! search, undo and squash, and the comparison's file actions (reveal, terminal, editor, export). One entity, attached by
//! the shell.
//!
//! Deviations:
//! - An entity (`HistoryActions`) instead of a static `Attach`. Command conditions never read it (a command refreshes
//!   while it is being updated); what they need lives in `Shared` (the platform adapters and the file state).
//! - Platform adapters come as `HistoryPlatform` (`set_platform`, from `PlatformServices`). Without them the clipboard is
//!   GPUI's own and the launches are disabled.
//! - `ResolveAuthor` (C#: a static hook nobody sets, so Git's configured identity signs a squash) is `set_resolve_author`
//!   with a synchronous callback.
//! - `ExportPatch` writes Git's patch with `Git::export_patch` into a temporary file next to the target, then moves it.
//! - After a squash the checkout is re-read in the background (C#: `Refresh()`, which as a user-started read clears the
//!   notice and any error the write just reported).
//! - Failures of launches and the clipboard are reported like the registry's `Failed` handler does (the status row,
//!   operation text = the command's label).

use std::cell::RefCell;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, AppContext as _, AsyncApp, ClipboardItem, Context, Entity, SharedString, Subscription, Task, WeakEntity,
};
use sgd_core::{AtPath, Cancel, Change, DiffKind, DiffRequest, Identity, Stands};

use super::undo_commit_dialog::published_note;
use super::{
    ChangesActions, CommitItem, CompareView, ComparisonWorkflow, FileHistoryOf, HistoryBranch, HistoryRules,
    HistoryWorkflow, SquashDialog, SquashPlan, StashWorkflow, UndoCommitDialog, WorkspaceController, WorkspaceEvent,
    WorkspaceSession, WorkspaceView, display, group,
};
use crate::commands::{CommandHandler, CommandRegistry, history_commands as ids};
use crate::dialogs::{DialogModel, DialogService};
use crate::header::SavePathDialog;
use crate::operations::{OperationError, OperationOptions, OperationTracker};
use crate::platform::{
    ClipboardService, EditorLauncher, FileFilter, FilePicker, PlatformServices, ShellLaunchError, ShellLauncher,
};
use crate::settings::SettingsStore;
use crate::shell::ComposerViewModel;

/// The adapters History's actions use (a slice of `PlatformServices`). C#: `shell.Platform`.
#[derive(Clone)]
pub struct HistoryPlatform {
    pub clipboard: Rc<dyn ClipboardService>,
    pub shell: Option<Arc<dyn ShellLauncher>>,
    pub editor: Option<Arc<dyn EditorLauncher>>,
    pub files: Option<Rc<dyn FilePicker>>,
}

impl Default for HistoryPlatform {
    /// GPUI's clipboard, and no launcher, editor or picker.
    fn default() -> Self {
        Self { clipboard: Rc::new(GpuiClipboard), shell: None, editor: None, files: None }
    }
}

impl From<&PlatformServices> for HistoryPlatform {
    fn from(services: &PlatformServices) -> Self {
        Self {
            clipboard: services.clipboard.clone(),
            shell: Some(services.shell.clone()),
            editor: Some(services.editor.clone()),
            files: Some(services.files.clone()),
        }
    }
}

/// The clipboard of the GPUI platform, for a shell started without `PlatformServices`.
struct GpuiClipboard;

impl ClipboardService for GpuiClipboard {
    fn set_text(&self, text: &str, cx: &mut App) -> anyhow::Result<()> {
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        Ok(())
    }
}

/// What a file command may do with a file of the checkout, and with the folder around it. What the app looks at by itself is
/// the same on every system: a link that leads to a full path is not followed (`sgd_core::look_inside`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct FileOnDisk {
    found: AtPath,
    /// The nearest folder around it that is there.
    folder: Option<PathBuf>,
}

impl FileOnDisk {
    fn of(root: &Path, path: &Path) -> Self {
        let is_there = |folder: &&Path| sgd_core::stands_at(root, folder) == Stands::Folder;
        let folder = folders_around(root, path).find(is_there);
        Self { found: sgd_core::look_inside(root, path), folder: folder.map(Path::to_path_buf) }
    }

    /// Whether a click may open the file. A click is the person's own request, so a link to a full path opens as well; on Windows
    /// it does not, where a full path is left to the person.
    fn opens(&self, windows: bool) -> bool {
        self.found.stands == Stands::File || self.leads_out(windows)
    }

    /// Whether a click shows the file in its folder; else the folder itself opens. (A link is shown as what it is.)
    fn is_shown(&self, windows: bool) -> bool {
        self.found.stands == Stands::File || self.found.is_link || self.leads_out(windows)
    }

    /// Why it does not open.
    fn why_closed(&self, windows: bool) -> &'static str {
        match self.found.stands {
            Stands::Elsewhere if windows => LEADS_TO_A_FULL_PATH,
            _ => "The file does not exist in this checkout",
        }
    }

    /// A link to a full path that a click follows.
    fn leads_out(&self, windows: bool) -> bool {
        self.found.stands == Stands::Elsewhere && !windows
    }
}

const LEADS_TO_A_FULL_PATH: &str = "This link leads to a full path, so it is not opened from here.";

/// Asks again at the click, on the worker: the disk may have changed since the command was offered.
fn refuse_a_full_path(root: &Path, path: &Path, windows: bool) -> Result<(), ShellLaunchError> {
    match sgd_core::stands_at(root, path) {
        Stands::Elsewhere if windows => Err(ShellLaunchError::new(LEADS_TO_A_FULL_PATH)),
        _ => Ok(()),
    }
}

/// The folder that a click opens a terminal in. The person asks for it, so where a click may follow a link to a full path, a
/// folder behind one counts.
fn folder_of_a_click(root: &Path, path: &Path, windows: bool) -> Option<PathBuf> {
    let is_there = |folder: &&Path| match sgd_core::stands_at(root, folder) {
        Stands::Folder => true,
        Stands::Elsewhere => !windows && folder.is_dir(),
        _ => false,
    };
    folders_around(root, path).find(is_there).map(Path::to_path_buf)
}

/// The checkout `root` as `path`, a file of it, spells it.
fn checkout_of(root: &Path, path: &Path) -> PathBuf {
    folders_around(root, path).last().unwrap_or(root).to_path_buf()
}

/// The folder of a file, the one around that, and so on up to the checkout.
fn folders_around<'a>(root: &'a Path, path: &'a Path) -> impl Iterator<Item = &'a Path> {
    path.ancestors().skip(1).take_while(move |folder| is_inside(root, folder))
}

/// The visible comparison's file: its path, and what is on the disk there. Checked on a worker whenever the request changes (no
/// disk access on the UI thread).
#[derive(Default)]
struct FileState {
    generation: u64,
    /// The checkout, spelled as in `path`.
    root: PathBuf,
    path: Option<PathBuf>,
    disk: FileOnDisk,
    /// A bare repository: there are no files, and one in its own folder that is named like a file of a commit (`config`)
    /// is not that file.
    is_bare: bool,
    /// What the state was last computed for (the request and the checkout), so a notification that changed neither
    /// does no work.
    key: Option<(Option<DiffRequest>, Option<String>)>,
}

impl FileState {
    /// The checkout and the file, for a click.
    fn at(&self) -> Option<(PathBuf, PathBuf)> {
        Some((self.root.clone(), self.path.clone()?))
    }

    fn reason(&self) -> &'static str {
        self.without_a_path().unwrap_or("The file's folder is not in this checkout")
    }

    fn missing_reason(&self) -> &'static str {
        self.without_a_path().unwrap_or_else(|| self.disk.why_closed(cfg!(windows)))
    }

    fn without_a_path(&self) -> Option<&'static str> {
        match self.path {
            Some(_) => None,
            None if self.is_bare => Some("A bare repository has no working files"),
            None => Some("Select a file"),
        }
    }
}

#[derive(Clone, Default)]
struct Shared {
    platform: Rc<RefCell<HistoryPlatform>>,
    file: Rc<RefCell<FileState>>,
}

type ResolveAuthor = Rc<dyn Fn(&WorkspaceSession, &App) -> Option<Identity>>;

/// C#: `HistoryActions`.
pub struct HistoryActions {
    workspace: Entity<WorkspaceController>,
    operations: Entity<OperationTracker>,
    history: Entity<HistoryWorkflow>,
    composer: Entity<ComposerViewModel>,
    changes_actions: Entity<ChangesActions>,
    commands: Entity<CommandRegistry>,
    dialogs: Entity<DialogService>,
    settings: Entity<SettingsStore>,
    shared: Shared,
    resolve_author: Option<ResolveAuthor>,
    file_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// The commands that follow the selection (C#: `selectionCommands`).
const SELECTION_COMMANDS: [&str; 10] = [
    ids::COPY_COMMIT_ID,
    ids::COPY_SHOWN_COMMIT_ID,
    ids::COPY_COMMIT_MESSAGE,
    ids::COPY_COMMIT_DETAILS,
    ids::UNDO_COMMIT,
    ids::SQUASH_COMMITS,
    ids::NEWER_COMMITS,
    ids::OLDER_COMMITS,
    ids::CLEAR_SEARCH,
    ids::SHOW_ALL_COMMITS,
];

const FILE_COMMANDS: [&str; 8] = [
    ids::FILE_HISTORY,
    ids::REVEAL_FILE,
    ids::OPEN_FILE_EXTERNALLY,
    ids::OPEN_IN_EDITOR,
    ids::OPEN_TERMINAL_HERE,
    ids::COPY_PATH,
    ids::COPY_RELATIVE_PATH,
    ids::EXPORT_PATCH,
];

impl HistoryActions {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        workspace: Entity<WorkspaceController>,
        operations: Entity<OperationTracker>,
        composer: Entity<ComposerViewModel>,
        changes_actions: Entity<ChangesActions>,
        commands: Entity<CommandRegistry>,
        dialogs: Entity<DialogService>,
        settings: Entity<SettingsStore>,
        cx: &mut Context<Self>,
    ) -> Self {
        let history = workspace.read(cx).history().clone();
        let stashes = workspace.read(cx).stashes().clone();
        let compare = workspace.read(cx).compare().clone();
        let mut subscriptions = vec![
            // Selection, eligibility, paging, search and the revision read all notify the workflow.
            cx.observe(&history, |this, _, cx| this.refresh_selection_commands(cx)),
            cx.subscribe(&workspace, |this, _, event: &WorkspaceEvent, cx| {
                if matches!(
                    event,
                    WorkspaceEvent::Opened | WorkspaceEvent::Refreshed { .. } | WorkspaceEvent::ViewChanged(_)
                ) {
                    this.update_file_state(true, cx);
                }
            }),
            // A close has no event, only a notification (the session is gone).
            cx.observe(&workspace, |this, _, cx| this.update_file_state(false, cx)),
            // The stash pane opening or closing changes which comparison the file commands act on.
            cx.observe(&stashes, |this, _: Entity<StashWorkflow>, cx| this.update_file_state(false, cx)),
            // So does "Compare branches", and its commit is the one whose ID is copied.
            cx.observe(&compare, |this, _, cx| {
                this.refresh_selection_commands(cx);
                this.update_file_state(false, cx);
            }),
        ];
        for comparison in workspace.read(cx).all_comparisons().clone() {
            subscriptions.push(cx.observe(&comparison, |this, _, cx| this.update_file_state(false, cx)));
        }
        let this = Self {
            workspace,
            operations,
            history,
            composer,
            changes_actions,
            commands,
            dialogs,
            settings,
            shared: Shared::default(),
            resolve_author: None,
            file_task: None,
            _subscriptions: subscriptions,
        };
        this.attach(cx);
        this.attach_external_actions(cx);
        this.refresh_selection_commands(cx);
        this
    }

    /// The adapters the actions use (clipboard, launcher, editor, pickers). Call it once the platform is known.
    pub fn set_platform(&mut self, platform: HistoryPlatform, cx: &mut Context<Self>) {
        *self.shared.platform.borrow_mut() = platform;
        self.refresh_selection_commands(cx);
        self.refresh_file_commands(cx);
    }

    /// Resolves the author of a squash (the changes feature's identity rules). `None`, or a `None` result, lets Git use
    /// its configured identity. C#: the static `ResolveAuthor`.
    pub fn set_resolve_author(&mut self, resolve: Option<ResolveAuthor>) {
        self.resolve_author = resolve;
    }

    // ------------------------------------------------------------------ the selection's commands

    fn refresh_selection_commands(&self, cx: &mut Context<Self>) {
        let history = self.history.read(cx);
        let count = history.selection_count();
        let other = history.is_other_branch();
        let undo = history.undo().clone();
        let squash = history.squash().clone();
        let copy_ids =
            if count > 1 { format!("Copy {} commit IDs", group(count)) } else { "Copy commit ID".to_string() };
        let copy_messages = if count > 1 {
            format!("Copy {} commit messages", group(count))
        } else {
            "Copy commit message".to_string()
        };
        let squash_label =
            if count > 1 { format!("Squash {} commits…", group(count)) } else { "Squash commits…".to_string() };
        self.commands.update(cx, |commands, cx| {
            commands.set_label(ids::COPY_COMMIT_ID, &copy_ids, cx);
            commands.set_label(ids::COPY_COMMIT_MESSAGE, &copy_messages, cx);
            commands.set_label(ids::SQUASH_COMMITS, &squash_label, cx);
            // Another branch's history: undo and squash edit the checked-out branch, so they leave the menu.
            commands.set_visible(ids::UNDO_COMMIT, count <= 1 && !other, cx);
            commands.set_visible(ids::SQUASH_COMMITS, count > 1 && !other, cx);
            commands.set_visible(ids::COPY_COMMIT_DETAILS, count <= 1, cx);
            commands.set_description(
                ids::UNDO_COMMIT,
                if undo.allowed { &undo.reason } else { HistoryRules::UNDO_DESCRIPTION },
                cx,
            );
            commands.set_description(
                ids::SQUASH_COMMITS,
                if squash.allowed { &squash.reason } else { "Combine the selected commits into one" },
                cx,
            );
            for id in SELECTION_COMMANDS {
                commands.refresh(id, cx);
            }
        });
    }

    fn refresh_file_commands(&self, cx: &mut Context<Self>) {
        self.commands.update(cx, |commands, cx| {
            for id in FILE_COMMANDS {
                commands.refresh(id, cx);
            }
        });
    }

    // ------------------------------------------------------------------ small helpers

    fn show_notice(&self, notice: String, cx: &mut Context<Self>) {
        self.operations.update(cx, |tracker, cx| tracker.show_notice(Some(SharedString::from(notice)), Vec::new(), cx));
    }

    /// A failure outside a tracked operation, shown in the status row under the command's label.
    fn report(&self, message: &str, label: &str, cx: &mut Context<Self>) {
        let error = OperationError::from_text(message, Some(label));
        self.operations.update(cx, |tracker, cx| tracker.report_error(error, cx));
    }

    fn set_clipboard(&self, text: &str, label: &str, cx: &mut Context<Self>) -> bool {
        let clipboard = self.shared.platform.borrow().clipboard.clone();
        match clipboard.set_text(text, cx) {
            Ok(()) => true,
            Err(error) => {
                self.report(&error.to_string(), label, cx);
                false
            }
        }
    }

    /// Starts a launch on a worker; a failure is reported under `label`.
    fn launch(
        &mut self,
        label: &'static str,
        work: impl FnOnce() -> Result<(), ShellLaunchError> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(crate::threading::caught_into(async move { work() })).await;
            if let Err(error) = result {
                this.update(cx, |this, cx| this.report(error.message(), label, cx)).ok();
            }
        })
        .detach();
    }

    // ------------------------------------------------------------------ commits

    fn copy_commit_id(&mut self, cx: &mut Context<Self>) {
        let list: Vec<String> =
            self.history.read(cx).selected_in_list_order().iter().map(|item| item.commit.id.clone()).collect();
        if list.is_empty() {
            return;
        }
        if !self.set_clipboard(&list.join("\n"), "Copy commit ID", cx) {
            return;
        }
        self.show_notice(
            if list.len() == 1 {
                format!("Copied {}", &list[0][..list[0].len().min(8)])
            } else {
                format!("Copied {} commit IDs", group(list.len()))
            },
            cx,
        );
    }

    /// The commit whose details are shown: that of "Compare branches" while the page covers History.
    fn shown_commit(
        workspace: &Entity<WorkspaceController>,
        history: &Entity<HistoryWorkflow>,
        cx: &App,
    ) -> Option<Arc<CommitItem>> {
        let compare = workspace.read(cx).compare().read(cx);
        if compare.is_open() { compare.selected_commit().cloned() } else { history.read(cx).selected_commit().cloned() }
    }

    fn copy_shown_commit_id(&mut self, cx: &mut Context<Self>) {
        let Some(commit) = Self::shown_commit(&self.workspace, &self.history, cx) else { return };
        if self.set_clipboard(&commit.commit.id, "Copy commit ID", cx) {
            self.show_notice(format!("Copied {}", commit.commit.short_id()), cx);
        }
    }

    fn copy_commit_message(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let commits: Vec<_> =
            self.history.read(cx).selected_in_list_order().iter().map(|item| item.commit.clone()).collect();
        let read = self.history.update(cx, |history, cx| history.read_messages(&commits, cx));
        cx.spawn(async move |this, cx| {
            let Some(messages) = read.await else { return };
            let text = messages
                .iter()
                .map(|message| message.trim_end())
                .filter(|message| !message.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            this.update(cx, |this, cx| {
                if text.is_empty() {
                    this.show_notice(
                        if commits.len() == 1 {
                            "The selected commit has no message."
                        } else {
                            "The selected commits have no message."
                        }
                        .to_string(),
                        cx,
                    );
                    return;
                }
                if this.set_clipboard(&text, "Copy commit message", cx) {
                    this.show_notice(
                        if commits.len() == 1 {
                            "Copied the commit message".to_string()
                        } else {
                            format!("Copied {} commit messages", group(commits.len()))
                        },
                        cx,
                    );
                }
            })
            .ok();
        })
    }

    /// Why "Copy commit details" is off, or `None`. (It replaces "Show commit in terminal": the app runs no Git
    /// program, so it has nothing to run in a terminal; the details are what the History list already holds.)
    fn details_blocked(history: &HistoryWorkflow) -> Option<String> {
        let [item] = history.selected_commits() else { return Some("Select one commit".into()) };
        if !HistoryRules::is_full_object_id(&item.commit.id) {
            return Some("This commit has no full object ID".into());
        }
        None
    }

    /// The ID, author, date and subject of the selected commit, as `git log` shows them.
    fn copy_commit_details(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.history.read(cx).selected_commits().first().cloned() else { return };
        let commit = &item.commit;
        let mut text = format!("commit {}\n", commit.id);
        for parent in &commit.parents {
            text.push_str(&format!("parent {parent}\n"));
        }
        text.push_str(&format!("Author: {}\nDate:   {}\n\n    {}\n", commit.author, commit.date, item.subject));
        if self.set_clipboard(&text, "Copy commit details", cx) {
            self.show_notice(format!("Copied the details of {}", commit.short_id()), cx);
        }
    }

    // ------------------------------------------------------------------ undo

    /// Undo the latest commit after a confirmation naming it; the write is `ChangesActions::undo_commit`, shared with
    /// the composer's strip.
    pub fn undo(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(()) };
        let history = self.history.read(cx);
        let [item] = history.selected_commits() else { return Task::ready(()) };
        let Some(branch) = session.status.branch.clone() else { return Task::ready(()) };
        if !history.undo().allowed {
            return Task::ready(());
        }
        let commit = item.commit.clone();
        let key = session.location.git_directory.to_string_lossy().into_owned();
        let keeps_draft = self.composer.read(cx).has_draft(&key);
        let dialog = cx.new(|_| UndoCommitDialog::new(commit.clone(), branch.clone(), None, keeps_draft));
        let completion = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        let (git, location) = (session.git.clone(), session.location.clone());
        let upstream = session.status.upstream.clone();
        dialog.update(cx, |dialog, cx| dialog.read_published(git, location, upstream, cx));
        cx.spawn(async move |this, cx| {
            if !completion.await {
                return;
            }
            let next = this
                .update(cx, |this, cx| {
                    // Re-check after the dialog: the checkout may have moved meanwhile (Core checks again under its
                    // write lock).
                    let current = this.workspace.read(cx).session().cloned();
                    let writing = this.operations.read(cx).is_writing();
                    match current {
                        Some(current)
                            if current.location == session.location
                                && current.status.head.as_deref() == Some(commit.id.as_str())
                                && current.status.branch.as_deref() == Some(branch.as_str())
                                && !writing =>
                        {
                            // One undo write for the app: the composer's (tracker, uncancellable, lists re-read,
                            // message back, notice). It re-reads the checkout after success and failure alike.
                            Some(
                                this.changes_actions.update(cx, |actions, cx| {
                                    actions.undo_commit(&current, branch, commit.id.clone(), cx)
                                }),
                            )
                        }
                        _ => {
                            this.operations.update(cx, |tracker, cx| {
                                tracker.report_error(
                                    OperationError {
                                        summary: "The checkout changed. Select the latest commit again to undo it."
                                            .into(),
                                        details: "The checkout changed while the confirmation was open.".into(),
                                        operation: Some("Undo commit".into()),
                                    },
                                    cx,
                                )
                            });
                            None
                        }
                    }
                })
                .ok()
                .flatten();
            if let Some(write) = next {
                write.await;
            }
        })
    }

    // ------------------------------------------------------------------ squash

    pub fn squash(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(()) };
        let history = self.history.read(cx);
        let Some(plan) = history.squash_plan().cloned().filter(|_| history.squash().allowed) else {
            return Task::ready(());
        };
        // The dialog opens at once on the subjects History already holds; the full messages load behind it and replace
        // them unless the user edited the field. Squash is enabled at once: confirming early uses the field as it is.
        let dialog = cx.new(|_| SquashDialog::new(plan.clone()));
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        let message_ids = plan.ids();
        let (git, location) = (session.git.clone(), session.location.clone());
        let workspace = self.workspace.clone();
        let same_location = session.location.clone();
        let upstream = session.status.upstream.clone();
        let newest = plan.oldest_first.last().map(|commit| commit.id.clone()).unwrap_or_default();
        dialog.update(cx, |dialog, cx| {
            drop(dialog.load_behind(
                "Loading the full messages…",
                move |cancel: Cancel| async move {
                    let note = message_ids
                        .first()
                        .and_then(|oldest| published_note(&git, &location, upstream.as_deref(), oldest, &newest));
                    Ok((note, git.read_messages(&location, &message_ids, &cancel)))
                },
                move |dialog, (note, messages), cx| {
                    if workspace.read(cx).session().is_some_and(|current| current.location == same_location) {
                        dialog.note_published(note, cx);
                        match messages {
                            Ok(messages) => dialog.messages_loaded(&messages, cx),
                            Err(_) => dialog.messages_failed(cx),
                        }
                    }
                },
                |dialog, _error, cx| dialog.messages_failed(cx),
                cx,
            ));
        });
        cx.spawn(async move |this, cx| {
            if !shown.await {
                return;
            }
            let message = dialog.read_with(cx, |dialog, _| dialog.message().trim().to_string());
            let run = this
                .update(cx, |this, cx| {
                    // Re-validate after the dialog (R32): same checkout, same tip, same selection, still eligible.
                    let current = this.workspace.read(cx).session().cloned();
                    let again = this.history.read(cx).squash_plan().map(SquashPlan::ids);
                    let writing = this.operations.read(cx).is_writing();
                    match current {
                        Some(current)
                            if current.status.head.as_deref() == Some(plan.expected_head.as_str())
                                && again.as_ref() == Some(&plan.ids())
                                && !writing =>
                        {
                            Some(this.run_squash(current, &plan, message, cx))
                        }
                        _ => {
                            this.operations.update(cx, |tracker, cx| {
                                tracker.report_error(
                                    OperationError {
                                        summary: "The checkout changed. Select the commits again to squash them."
                                            .into(),
                                        details: "HEAD, the branch or the selection changed while the squash message was edited."
                                            .into(),
                                        operation: Some("Squash commits".into()),
                                    },
                                    cx,
                                )
                            });
                            None
                        }
                    }
                })
                .ok()
                .flatten();
            if let Some(run) = run {
                run.await;
                // Either way the tip may have moved: re-read the status (History reloads when the tip changed).
                this.update(cx, |this, cx| this.workspace.update(cx, |workspace, cx| workspace.refresh(true, cx)))
                    .ok();
            }
        })
    }

    fn run_squash(
        &mut self,
        session: Rc<WorkspaceSession>,
        plan: &SquashPlan,
        message: String,
        cx: &mut Context<Self>,
    ) -> Task<Option<()>> {
        let author = self.resolve_author.as_ref().and_then(|resolve| resolve(&session, cx));
        let count = plan.oldest_first.len();
        let (branch, expected, commit_ids) = (plan.branch.clone(), plan.expected_head.clone(), plan.ids());
        let (git, location) = (session.git.clone(), session.location.clone());
        OperationTracker::run(
            &self.operations,
            format!("Squashing {count} commits…"),
            OperationOptions::UNCANCELLABLE_WRITE,
            Some(SharedString::from(format!("Squashed {count} commits"))),
            cx,
            move |handle| {
                let text = format!("Squashing {count} commits on {branch}…");
                handle.enter_finishing(Some(&text));
                handle.say_when_cancelled("Squash cancelled. Nothing was changed.");
                async move {
                    let (report, cancel) = (handle.signing_progress(&text), handle.cancel());
                    git.squash_commits_with(
                        &location,
                        &branch,
                        &expected,
                        &commit_ids,
                        &message,
                        author.as_ref(),
                        Some(&report),
                        cancel,
                    )
                }
            },
        )
    }

    // ------------------------------------------------------------------ comparison files

    fn active_comparison(&self, cx: &App) -> Entity<ComparisonWorkflow> {
        self.workspace.read(cx).active_comparison(cx)
    }

    fn active_request(&self, cx: &App) -> Option<DiffRequest> {
        let workspace = self.workspace.read(cx);
        workspace.has_session().then(|| workspace.active_comparison(cx).read(cx).request().cloned()).flatten()
    }

    /// Re-derives the file the commands act on. `force`: even when the request and checkout are the ones the state was
    /// last computed for (a refresh: the file may have appeared or gone).
    fn update_file_state(&mut self, force: bool, cx: &mut Context<Self>) {
        let request = self.active_request(cx);
        let root = self.workspace.read(cx).session().map(|session| session.checkout_path());
        let key = (request.clone(), root.clone());
        if !force && self.shared.file.borrow().key.as_ref() == Some(&key) {
            return;
        }
        let is_bare = self.workspace.read(cx).session().is_some_and(|session| session.location.is_bare);
        let path = match (&request, &root) {
            (Some(request), Some(root)) if !is_bare => full_path(root, request),
            _ => None,
        };
        let checkout = match (&path, &root) {
            (Some(path), Some(root)) => checkout_of(Path::new(root), path),
            _ => PathBuf::new(),
        };
        let generation = {
            let mut state = self.shared.file.borrow_mut();
            state.generation += 1;
            state.key = Some(key);
            state.root = checkout.clone();
            state.path = path.clone();
            state.disk = FileOnDisk::default();
            state.is_bare = is_bare;
            state.generation
        };
        self.refresh_file_commands(cx);
        let Some(path) = path else {
            self.file_task = None;
            return;
        };
        let shared = self.shared.file.clone();
        self.file_task = Some(cx.spawn(async move |this, cx| {
            let probed =
                cx.background_spawn(crate::threading::caught(async move { FileOnDisk::of(&checkout, &path) })).await;
            this.update(cx, |this, cx| {
                {
                    let mut state = shared.borrow_mut();
                    if state.generation != generation {
                        return;
                    }
                    // A probe that panicked does not say the file exists or is missing: the file commands are off and
                    // the error shows.
                    state.disk = probed.as_ref().ok().cloned().unwrap_or_default();
                }
                this.refresh_file_commands(cx);
                if let Err(error) = &probed {
                    this.operations.update(cx, |tracker, cx| {
                        tracker.report_error(error.operation_error(Some("Checking the file")), cx)
                    });
                }
            })
            .ok();
        }));
    }

    /// "Open in editor" of a row of "Find in files": a file of the checkout, by its path from the top.
    pub fn open_found(&mut self, path: &str, cx: &mut Context<Self>) {
        let session = self.workspace.read(cx).session().cloned();
        let Some(root) = session.and_then(|session| session.location.worktree_path.clone()) else { return };
        let Some(full) = path_in(&root, &root.join(path)) else { return };
        self.open_in_editor(Some(root), full, cx);
    }

    /// Why "History of this file" of such a row can't be shown, or None. `on_disk`: it was found in the working folder.
    pub fn found_history_blocked(&self, path: &str, on_disk: bool, cx: &App) -> Option<&'static str> {
        found_history_path(&self.workspace, path, on_disk, cx).err()
    }

    /// "History of this file" of such a row: the checkout's history, or, in a bare repository, that of the branch that
    /// History shows. `commit` is selected where the list has it. The page closes; its question and what it found stay for
    /// the next time.
    pub fn show_found_history(&mut self, path: &str, on_disk: bool, commit: Option<&str>, cx: &mut Context<Self>) {
        let Ok(path) = found_history_path(&self.workspace, path, on_disk, cx) else { return };
        let of = if on_disk { FileHistoryOf::Checkout } else { FileHistoryOf::Shown };
        self.history.update(cx, |history, cx| history.show_file_history_at(&path, of, commit, cx));
        let find = self.workspace.read(cx).find().clone();
        find.update(cx, |find, cx| find.close(cx));
    }

    /// "Copy path" and "Copy line" of such a row. `label` names the action where it fails.
    pub fn copy_found(&mut self, label: &str, text: &str, cx: &mut Context<Self>) {
        if self.set_clipboard(text, label, cx) {
            let said = match label {
                "Copy line" => "Copied the line".to_string(),
                _ => format!("Copied {text}"),
            };
            self.show_notice(said, cx);
        }
    }

    /// The editor chosen in Settings, else the OS default editor (C#: `SettingsFeature.OpenInEditorAsync`).
    /// `checkout`: that of a file in one; a file that the person named has none.
    fn open_in_editor(&mut self, checkout: Option<PathBuf>, path: PathBuf, cx: &mut Context<Self>) {
        let editor_path = self.settings.read(cx).current().editor_path.clone().filter(|path| !path.trim().is_empty());
        let platform = self.shared.platform.borrow().clone();
        let file = path.display().to_string();
        let allowed = move || match checkout {
            Some(checkout) => refuse_a_full_path(&checkout, &path, cfg!(windows)),
            None => Ok(()),
        };
        match (platform.editor, platform.shell) {
            (Some(editor), _) => self.launch(
                "Open in editor",
                move || allowed().and_then(|()| editor.open_in_editor(editor_path.as_deref(), &file)),
                cx,
            ),
            (None, Some(shell)) => {
                self.launch("Open in editor", move || allowed().and_then(|()| shell.open_file(&file)), cx)
            }
            (None, None) => {}
        }
    }

    fn open_externally(&mut self, root: PathBuf, path: PathBuf, cx: &mut Context<Self>) {
        let Some(shell) = self.shared.platform.borrow().shell.clone() else { return };
        let work = move || {
            refuse_a_full_path(&root, &path, cfg!(windows))?;
            shell.open_file(&path.display().to_string())
        };
        self.launch("Open externally", work, cx);
    }

    /// Saves the full patch of the visible comparison (streamed by Git into a temporary file next to the target, then
    /// moved over it) and opens it in the editor chosen in Settings, or the OS default.
    pub fn export_patch(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let Some(session) = self.workspace.read(cx).session().cloned() else { return Task::ready(()) };
        let comparison = self.active_comparison(cx);
        let Some(request) = comparison.read(cx).request().cloned() else { return Task::ready(()) };
        // The comparison's own checkout: a submodule's comparison reads in the submodule, not in the session's checkout.
        let checkout = comparison.read(cx).checkout().cloned().unwrap_or_else(|| session.location.clone());
        let Some(files) = self.shared.platform.borrow().files.clone() else { return Task::ready(()) };
        let name = request.path.rsplit('/').next().unwrap_or(&request.path).to_string();
        let filters = [FileFilter::new("Patch files", &["*.patch", "*.diff"]), FileFilter::new("All files", &["*"])];
        let picked = files.pick_save_file(
            "Save patch",
            Some(&format!("{name}.patch")),
            Some(&session.checkout_path()),
            &filters,
            cx,
        );
        let suggested = Path::new(&session.checkout_path()).join(format!("{name}.patch")).display().to_string();
        cx.spawn(async move |this, cx| {
            // The system's save dialog asks itself before it names a file that is there; a typed path is asked about
            // here.
            let (target, replace) = match picked.await {
                Ok(Some(target)) => (target, true),
                Ok(None) => return,
                Err(error) => {
                    log::warn!("the save dialog failed: {error:#}");
                    match Self::type_patch_path(&this, &suggested, cx).await {
                        Some(typed) => typed,
                        None => return,
                    }
                }
            };
            let saved = this
                .update(cx, |this, cx| {
                    let file_name = Path::new(&target)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let git = session.git.clone();
                    let location = checkout.clone();
                    let (request, written) = (request.clone(), target.clone());
                    OperationTracker::run(
                        &this.operations,
                        format!("Saving the patch of {name}…"),
                        OperationOptions::READ,
                        Some(SharedString::from(format!("Saved {file_name}"))),
                        cx,
                        move |handle| {
                            let cancel = handle.cancel().clone();
                            async move { write_patch(&git, &location, &request, Path::new(&written), replace, &cancel) }
                        },
                    )
                })
                .ok();
            let Some(saved) = saved else { return };
            if saved.await.is_some() {
                this.update(cx, |this, cx| this.open_in_editor(None, PathBuf::from(&target), cx)).ok();
            }
        })
    }

    /// The patch's path as the person types it where there is no save dialog, and whether a file there may be
    /// replaced: one that is there is named and asked about first.
    async fn type_patch_path(this: &WeakEntity<Self>, suggested: &str, cx: &mut AsyncApp) -> Option<(String, bool)> {
        let (dialog, shown) = this
            .update(cx, |this, cx| {
                let dialog = cx.new(|_| SavePathDialog::new("Export patch", "Save", suggested));
                let shown = this.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
                (dialog, shown)
            })
            .ok()?;
        if !shown.await {
            return None;
        }
        let target = dialog.read_with(cx, |dialog, _| dialog.path_text());
        let looked = PathBuf::from(&target);
        let there = cx
            .background_spawn(crate::threading::caught(async move { std::fs::symlink_metadata(looked).is_ok() }))
            .await;
        let there = match there {
            Ok(there) => there,
            Err(error) => {
                let shown = error.operation_error(Some("Export patch"));
                this.update(cx, |this, cx| this.operations.update(cx, |tracker, cx| tracker.report_error(shown, cx)))
                    .ok();
                return None;
            }
        };
        if !there {
            return Some((target, false));
        }
        let confirmed = this
            .update(cx, |this, cx| {
                let name = Path::new(&target).file_name().map(|name| name.to_string_lossy().into_owned());
                this.dialogs.update(cx, |dialogs, cx| {
                    dialogs.confirm(
                        format!("Replace {}?", name.unwrap_or_default()),
                        "A file is there already. Its content will be lost.",
                        Some(target.clone().into()),
                        "Replace",
                        true,
                        cx,
                    )
                })
            })
            .ok()?;
        confirmed.await.then_some((target, true))
    }

    // ------------------------------------------------------------------ attaching

    /// The comparison's one suggested action for binary and too-large files ("Open externally"). It is asked while a
    /// comparison updates, possibly inside the workspace controller's own update, so it reads no entity: the checkout
    /// is the request's own directory.
    fn attach_external_actions(&self, cx: &mut Context<Self>) {
        let actions: WeakEntity<Self> = cx.weak_entity();
        for comparison in self.workspace.read(cx).all_comparisons().clone() {
            let actions = actions.clone();
            comparison.update(cx, |comparison, _| {
                comparison.set_external_action(Some(Rc::new(move |request: &DiffRequest, _: &App| {
                    let path = full_path(&display(&request.directory), request)?;
                    let root = checkout_of(&request.directory, &path);
                    let actions = actions.clone();
                    let run: crate::Handler = Rc::new(move |_, cx| {
                        let (root, path) = (root.clone(), path.clone());
                        actions.update(cx, |actions, cx| actions.open_externally(root, path, cx)).ok();
                    });
                    Some((SharedString::from("Open externally"), run))
                })));
            });
        }
    }

    fn attach(&self, cx: &mut Context<Self>) {
        let actions: WeakEntity<Self> = cx.weak_entity();
        let history = self.history.clone();
        let shared = self.shared.clone();
        let mut handlers: Vec<(&str, CommandHandler)> = Vec::new();
        let run = |actions: &WeakEntity<Self>, f: fn(&mut Self, &mut Context<Self>)| {
            let actions = actions.clone();
            CommandHandler::new(move |_, cx| {
                actions.update(cx, f).ok();
            })
        };
        let run_task = |actions: &WeakEntity<Self>, f: fn(&mut Self, &mut Context<Self>) -> Task<()>| {
            let actions = actions.clone();
            CommandHandler::new(move |_, cx| {
                actions.update(cx, |this, cx| f(this, cx).detach()).ok();
            })
        };

        // ---- commits
        {
            let when = history.clone();
            handlers.push((
                ids::COPY_COMMIT_ID,
                run(&actions, Self::copy_commit_id)
                    .when(move |cx| when.read(cx).selection_count() > 0)
                    .disabled_reason(|_| Some("Select a commit".into())),
            ));
        }
        {
            let (workspace, when) = (self.workspace.clone(), history.clone());
            handlers.push((
                ids::COPY_SHOWN_COMMIT_ID,
                run(&actions, Self::copy_shown_commit_id)
                    .when(move |cx| Self::shown_commit(&workspace, &when, cx).is_some())
                    .disabled_reason(|_| Some("Select a commit".into())),
            ));
        }
        {
            let (when, reason) = (history.clone(), history.clone());
            handlers.push((
                ids::COPY_COMMIT_MESSAGE,
                run_task(&actions, Self::copy_commit_message)
                    .when(move |cx| {
                        let history = when.read(cx);
                        history.selection_count() > 0 && !history.is_reading_revisions()
                    })
                    .disabled_reason(move |cx| {
                        Some(
                            if reason.read(cx).selection_count() == 0 {
                                "Select a commit"
                            } else {
                                "Reading commit messages…"
                            }
                            .to_string(),
                        )
                    }),
            ));
        }
        {
            let (when, reason) = (history.clone(), history.clone());
            handlers.push((
                ids::COPY_COMMIT_DETAILS,
                run(&actions, Self::copy_commit_details)
                    .when(move |cx| Self::details_blocked(when.read(cx)).is_none())
                    .disabled_reason(move |cx| Self::details_blocked(reason.read(cx))),
            ));
        }
        {
            let (when, reason, run_on) = (history.clone(), history.clone(), history.clone());
            handlers.push((
                ids::NEWER_COMMITS,
                CommandHandler::new(move |_, cx| run_on.update(cx, |history, cx| history.newer_page(cx)))
                    .when(move |cx| when.read(cx).can_go_newer())
                    .disabled_reason(move |cx| {
                        Some(
                            if reason.read(cx).is_loading_commits() {
                                "Reading commits…"
                            } else {
                                "This is the newest page"
                            }
                            .to_string(),
                        )
                    }),
            ));
        }
        {
            let (when, reason, run_on) = (history.clone(), history.clone(), history.clone());
            handlers.push((
                ids::OLDER_COMMITS,
                CommandHandler::new(move |_, cx| run_on.update(cx, |history, cx| history.older_page(cx)))
                    .when(move |cx| when.read(cx).can_go_older())
                    .disabled_reason(move |cx| {
                        Some(
                            if reason.read(cx).is_loading_commits() {
                                "Reading commits…"
                            } else {
                                "This is the oldest page"
                            }
                            .to_string(),
                        )
                    }),
            ));
        }
        {
            let (when, run_on) = (history.clone(), history.clone());
            handlers.push((
                ids::CLEAR_SEARCH,
                CommandHandler::new(move |_, cx| run_on.update(cx, |history, cx| history.clear_search(cx)))
                    .when(move |cx| {
                        let history = when.read(cx);
                        history.has_search_text() || history.is_search_active()
                    })
                    .disabled_reason(|_| Some("Nothing to clear".into())),
            ));
        }
        {
            let (when, reason) = (history.clone(), history.clone());
            handlers.push((
                ids::UNDO_COMMIT,
                run_task(&actions, Self::undo)
                    .when(move |cx| when.read(cx).undo().allowed)
                    .disabled_reason(move |cx| Some(reason.read(cx).undo().reason.clone())),
            ));
        }
        {
            let (when, reason) = (history.clone(), history.clone());
            handlers.push((
                ids::SQUASH_COMMITS,
                run_task(&actions, Self::squash)
                    .when(move |cx| when.read(cx).squash().allowed)
                    .disabled_reason(move |cx| Some(reason.read(cx).squash().reason.clone())),
            ));
        }

        {
            let (when, run_on) = (history.clone(), history.clone());
            handlers.push((
                ids::SHOW_ALL_COMMITS,
                CommandHandler::new(move |_, cx| run_on.update(cx, |history, cx| history.show_all_commits(cx)))
                    .when(move |cx| when.read(cx).only_file().is_some())
                    .disabled_reason(|_| Some("All commits are shown".into())),
            ));
        }

        // ---- comparison file actions
        {
            let (run_on, when, reason) = (self.workspace.clone(), self.workspace.clone(), self.workspace.clone());
            handlers.push((
                ids::FILE_HISTORY,
                CommandHandler::new(move |_, cx| show_file_history(&run_on, None, cx))
                    .when(move |cx| file_history_refusal(&when, cx).is_none())
                    .disabled_reason(move |cx| file_history_refusal(&reason, cx).map(str::to_string)),
            ));
        }
        {
            let (when, reason, run_shared) = (shared.clone(), shared.clone(), shared.clone());
            let actions = actions.clone();
            handlers.push((
                ids::REVEAL_FILE,
                CommandHandler::new(move |_, cx| {
                    let (disk, path) = {
                        let state = run_shared.file.borrow();
                        (state.disk.clone(), state.path.clone())
                    };
                    let Some(shell) = run_shared.platform.borrow().shell.clone() else { return };
                    actions
                        .update(cx, |actions, cx| match (disk.is_shown(cfg!(windows)), path, disk.folder) {
                            (true, Some(path), _) => {
                                let file = path.display().to_string();
                                actions.launch("Reveal in the file manager", move || shell.reveal_file(&file), cx)
                            }
                            (_, _, Some(folder)) => {
                                let folder = folder.display().to_string();
                                actions.launch("Reveal in the file manager", move || shell.open_folder(&folder), cx)
                            }
                            _ => {}
                        })
                        .ok();
                })
                .when(move |_| when.file.borrow().disk.folder.is_some() && when.platform.borrow().shell.is_some())
                .disabled_reason(move |_| file_reason(&reason, FileReason::Folder)),
            ));
        }
        {
            let (when, reason, run_shared) = (shared.clone(), shared.clone(), shared.clone());
            let actions = actions.clone();
            handlers.push((
                ids::OPEN_FILE_EXTERNALLY,
                CommandHandler::new(move |_, cx| {
                    let file = run_shared.file.borrow().at();
                    if let Some((root, path)) = file {
                        actions.update(cx, |actions, cx| actions.open_externally(root, path, cx)).ok();
                    }
                })
                .when(move |_| when.file.borrow().disk.opens(cfg!(windows)) && when.platform.borrow().shell.is_some())
                .disabled_reason(move |_| file_reason(&reason, FileReason::Exists)),
            ));
        }
        {
            let (when, reason, run_shared) = (shared.clone(), shared.clone(), shared.clone());
            let actions = actions.clone();
            handlers.push((
                ids::OPEN_IN_EDITOR,
                CommandHandler::new(move |_, cx| {
                    let file = run_shared.file.borrow().at();
                    if let Some((root, path)) = file {
                        actions.update(cx, |actions, cx| actions.open_in_editor(Some(root), path, cx)).ok();
                    }
                })
                .when(move |_| {
                    let platform = when.platform.borrow();
                    when.file.borrow().disk.opens(cfg!(windows))
                        && (platform.editor.is_some() || platform.shell.is_some())
                })
                .disabled_reason(move |_| file_reason(&reason, FileReason::Exists)),
            ));
        }
        {
            let (when, reason, run_shared) = (shared.clone(), shared.clone(), shared.clone());
            let actions = actions.clone();
            handlers.push((
                ids::OPEN_TERMINAL_HERE,
                CommandHandler::new(move |_, cx| {
                    let file = run_shared.file.borrow().at();
                    let Some(shell) = run_shared.platform.borrow().shell.clone() else { return };
                    if let Some((root, path)) = file {
                        let work = move || {
                            let folder = folder_of_a_click(&root, &path, cfg!(windows)).unwrap_or(root);
                            shell.open_terminal(&folder.display().to_string())
                        };
                        actions.update(cx, |actions, cx| actions.launch("Open terminal here", work, cx)).ok();
                    }
                })
                .when(move |_| when.file.borrow().disk.folder.is_some() && when.platform.borrow().shell.is_some())
                .disabled_reason(move |_| file_reason(&reason, FileReason::Folder)),
            ));
        }
        {
            let (when, reason, run_shared) = (shared.clone(), shared.clone(), shared.clone());
            let actions = actions.clone();
            handlers.push((
                ids::COPY_PATH,
                CommandHandler::new(move |_, cx| {
                    let path = run_shared.file.borrow().path.clone();
                    if let Some(path) = path {
                        actions
                            .update(cx, |actions, cx| {
                                let text = path.display().to_string();
                                if actions.set_clipboard(&text, "Copy path", cx) {
                                    actions.show_notice(format!("Copied {text}"), cx);
                                }
                            })
                            .ok();
                    }
                })
                .when(move |_| when.file.borrow().path.is_some())
                .disabled_reason(move |_| file_reason(&reason, FileReason::Path)),
            ));
        }
        {
            let workspace = self.workspace.clone();
            let when_shared = shared.clone();
            let has_request = move |cx: &App| {
                let workspace = workspace.read(cx);
                workspace.has_session() && workspace.active_comparison(cx).read(cx).request().is_some()
            };
            // The request carries Git's spelling, including forward slashes and the new name
            // of a rename. No path on disk is needed for a deleted file or a historical revision.
            let can_copy = has_request.clone();
            let copy = actions.clone();
            handlers.push((
                ids::COPY_RELATIVE_PATH,
                CommandHandler::new(move |_, cx| {
                    copy.update(cx, |actions, cx| {
                        if let Some(request) = actions.active_request(cx)
                            && actions.set_clipboard(&request.path, "Copy relative path", cx)
                        {
                            actions.show_notice(format!("Copied {}", request.path), cx);
                        }
                    })
                    .ok();
                })
                .when(can_copy)
                .disabled_reason(|_| Some("Select a file".into())),
            ));
            handlers.push((
                ids::EXPORT_PATCH,
                run_task(&actions, Self::export_patch)
                    .when(move |cx| has_request(cx) && when_shared.platform.borrow().files.is_some())
                    .disabled_reason(|_| Some("Select a file".into())),
            ));
        }
        self.commands.update(cx, |commands, cx| {
            for (id, handler) in handlers {
                commands.set_handler(id, handler, cx);
            }
        });
    }
}

/// While "Compare branches" is shown: the side whose files it lists, or None in it when that branch is not in the list (any
/// more).
fn compared_side<'a>(workspace: &WorkspaceController, cx: &'a App) -> Option<Option<&'a HistoryBranch>> {
    let compare = workspace.compare().read(cx);
    if workspace.view() != WorkspaceView::History || !compare.is_open() {
        return None;
    }
    let gone = compare.selected_file().is_some_and(|file| file.letter.as_ref() == "D");
    let first = match compare.view() {
        CompareView::Ahead => true,
        CompareView::Behind => false,
        // (the differences read from the second side to the first: a file that is gone is the second's)
        CompareView::Differences => !gone,
    };
    Some(compare.side_branch(first))
}

/// "History of this file" of the file the comparison shows, with `commit` selected where the list has it. From "Compare
/// branches" the history is that of the side whose files are listed, and the page closes.
pub fn show_file_history(workspace: &Entity<WorkspaceController>, commit: Option<&str>, cx: &mut App) {
    let Ok(path) = history_path(workspace, cx) else { return };
    let (history, compare, side, view) = {
        let shown = workspace.read(cx);
        let side = compared_side(shown, cx).map(|side| side.cloned());
        (shown.history().clone(), shown.compare().clone(), side, shown.view())
    };
    let of = match &side {
        Some(None) => return, // (`history_path` has said why)
        Some(Some(branch)) => FileHistoryOf::Branch(branch),
        // (History may show another branch than the one whose changes these are)
        None if view == WorkspaceView::Changes => FileHistoryOf::Checkout,
        None => FileHistoryOf::Shown,
    };
    history.update(cx, |history, cx| history.show_file_history_at(&path, of, commit, cx));
    if side.is_some() {
        compare.update(cx, |compare, cx| compare.close(cx));
    }
    workspace.update(cx, |workspace, cx| workspace.set_view(WorkspaceView::History, cx));
}

/// Why the file of the shown comparison has no history to list; None when it has one.
pub fn file_history_refusal(workspace: &Entity<WorkspaceController>, cx: &App) -> Option<&'static str> {
    history_path(workspace, cx).err()
}

/// The path whose history "History of this file" lists for the shown comparison: the name the file has in the commit, or,
/// for a change in the working folder, the name HEAD knows it by. Else why there is none.
fn history_path(workspace: &Entity<WorkspaceController>, cx: &App) -> Result<String, &'static str> {
    let workspace = workspace.read(cx);
    let session = workspace.session().ok_or("Open a repository first")?;
    let request = workspace.active_comparison(cx).read(cx).request().ok_or("Select a file")?;
    if let Some(None) = compared_side(workspace, cx) {
        return Err("The branch of this file is not in the list any more");
    }
    let path = match request.kind {
        DiffKind::Commit => request.path.clone(),
        kind => name_in_head(session, &request.path, request.old_path.as_deref(), kind == DiffKind::Untracked)?,
    };
    named_by_text(path)
}

/// The path whose history "History of this file" lists for a file that "Find in files" found, else why there is none.
/// `on_disk`: it was found in the working folder, not in a commit.
fn found_history_path(
    workspace: &Entity<WorkspaceController>,
    path: &str,
    on_disk: bool,
    cx: &App,
) -> Result<String, &'static str> {
    let session = workspace.read(cx).session().ok_or("Open a repository first")?;
    named_by_text(if on_disk { name_in_head(session, path, None, false)? } else { path.to_string() })
}

/// The name HEAD knows the file `path` of the working folder by. `old_path` and `untracked`: what its row says, for a row
/// of the changes.
fn name_in_head(
    session: &WorkspaceSession,
    path: &str,
    old_path: Option<&str>,
    untracked: bool,
) -> Result<String, &'static str> {
    if session.status.head.is_none() {
        return Err("This checkout has no commits");
    }
    // (a file whose renaming is staged has its old name in HEAD, in its unstaged row too)
    let changes = || session.status.changes.iter().filter(|change| change.path == path);
    let old = old_path.or_else(|| changes().find_map(|change| change.old_path.as_deref()));
    // A file that was removed from the index only has a second, untracked row; HEAD still has it. So it has one that a
    // merge added on this side, or on both. (`git add --intent-to-add` is an A in the second place.)
    let in_head = |change: &Change| match (change.is_unmerged, change.index_code, change.worktree_code) {
        _ if change.is_untracked => false,
        (true, ours, theirs) => (ours, theirs) != ('U', 'A'),
        (false, staged, unstaged) => staged != 'A' && unstaged != 'A',
    };
    let listed = untracked || changes().next().is_some();
    match old {
        Some(old) => Ok(old.to_string()),
        None if listed && !changes().any(in_head) => Err("A new file has no history yet"),
        None => Ok(path.to_string()),
    }
}

/// `path`, unless the name is not text: such a one is shown with a replacement mark, which no commit has.
fn named_by_text(path: String) -> Result<String, &'static str> {
    if path.contains(char::REPLACEMENT_CHARACTER) {
        return Err("This file's name is not text, so its history can't be shown");
    }
    Ok(path)
}

#[derive(Clone, Copy)]
enum FileReason {
    Folder,
    Exists,
    Path,
}

/// The tooltip of a disabled file command (C#: `Reason` and `MissingReason`).
fn file_reason(shared: &Shared, which: FileReason) -> Option<String> {
    let state = shared.file.borrow();
    Some(
        match which {
            FileReason::Exists => state.missing_reason(),
            FileReason::Folder | FileReason::Path => state.reason(),
        }
        .to_string(),
    )
}

/// Streams the patch into a temporary file next to `target`, then moves it over the target; without `replace` only
/// when nothing is there. The temporary file never outlives the call.
fn write_patch(
    git: &sgd_core::Git,
    location: &sgd_core::RepositoryLocation,
    request: &DiffRequest,
    target: &Path,
    replace: bool,
    cancel: &Cancel,
) -> anyhow::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let unique = format!(
        "{:x}{:x}",
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let temporary = PathBuf::from(format!("{}.{unique}.tmp", target.display()));
    let result = (|| -> anyhow::Result<()> {
        let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
        let mut output = std::io::BufWriter::with_capacity(64 * 1024, file);
        git.export_patch(location, request, &mut output, Some(cancel))?;
        output.flush()?;
        drop(output);
        move_into_place(&temporary, target, replace)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// Renames `temporary` to `target`; without `replace` only when nothing is there.
fn move_into_place(temporary: &Path, target: &Path, replace: bool) -> std::io::Result<()> {
    if replace {
        return std::fs::rename(temporary, target);
    }
    // The name is taken first: a file that came meanwhile is not moved over.
    let claim = std::fs::OpenOptions::new().write(true).create_new(true).open(target)?.metadata()?;
    std::fs::rename(temporary, target).inspect_err(|_| {
        // What is left of a move that failed is our empty file, unless something else has been put there since.
        if std::fs::symlink_metadata(target).is_ok_and(|now| is_untouched(&claim, &now)) {
            let _ = std::fs::remove_file(target);
        }
    })
}

/// Whether `now` is still the empty file `claim` was.
fn is_untouched(claim: &std::fs::Metadata, now: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt as _;
        (claim.dev(), claim.ino()) == (now.dev(), now.ino())
    };
    #[cfg(not(unix))]
    let same = claim.created().ok() == now.created().ok();
    same && now.is_file() && now.len() == 0 && claim.modified().ok() == now.modified().ok()
}

/// `Path.GetFullPath` without the file system: separators and `.` and `..` resolved.
fn lexical(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !result.pop() {
                    result.push("..");
                }
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

/// `folder` is `root` or below it (component-wise; case-insensitive on Windows, as `Path.GetRelativePath` is).
fn is_inside(root: &Path, folder: &Path) -> bool {
    let (root, folder) = (lexical(Path::new(&display(root))), lexical(Path::new(&display(folder))));
    let mut folder = folder.components();
    for expected in root.components() {
        match folder.next() {
            Some(actual) if same_component(expected, actual) => {}
            _ => return false,
        }
    }
    true
}

fn same_component(a: Component, b: Component) -> bool {
    if cfg!(windows) {
        a.as_os_str().to_string_lossy().eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
    } else {
        a == b
    }
}

/// The checkout path of a request's file, if it stays inside the checkout (R32's rule).
fn full_path(checkout: &str, request: &DiffRequest) -> Option<PathBuf> {
    path_in(Path::new(checkout), &request.directory.join(&request.path))
}

/// The full path `path` with the separators of the system, if it stays inside the checkout.
pub(super) fn path_in(checkout: &Path, path: &Path) -> Option<PathBuf> {
    let root = lexical(&std::path::absolute(checkout).ok()?);
    let full = lexical(&std::path::absolute(path).ok()?);
    is_inside(&root, &full).then(|| PathBuf::from(display(&full)))
}

/// The full path `path` from the top of the checkout, with `/`; None where it is outside.
pub(super) fn path_from_top(checkout: &Path, path: &Path) -> Option<String> {
    let full = path_in(checkout, path)?;
    let root = PathBuf::from(display(&lexical(&std::path::absolute(checkout).ok()?)));
    let below = full.components().skip(root.components().count());
    Some(below.map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a click may do with a link differs between the systems; what the app looks at by itself does not.
    #[test]
    fn a_link_to_a_full_path_opens_by_a_click_except_on_windows() {
        use Stands::*;
        // stands at the path, a link by itself | opens, shown in its folder: on Windows; elsewhere
        for (stands, is_link, windows, elsewhere) in [
            (File, false, (true, true), (true, true)),
            (File, true, (true, true), (true, true)),
            (Folder, false, (false, false), (false, false)),
            (Folder, true, (false, true), (false, true)),
            (Nothing, false, (false, false), (false, false)),
            (Nothing, true, (false, true), (false, true)),
            (Elsewhere, true, (false, true), (true, true)),
            (Elsewhere, false, (false, false), (true, true)),
            (Other, false, (false, false), (false, false)),
        ] {
            let disk = FileOnDisk { found: AtPath { stands, is_link, ..AtPath::default() }, folder: None };
            for (system, expected) in [(true, windows), (false, elsewhere)] {
                let what = format!("{stands:?}, a link {is_link}, Windows {system}");
                assert_eq!((disk.opens(system), disk.is_shown(system)), expected, "{what}");
                let full = stands == Elsewhere && system;
                assert_eq!(disk.why_closed(system) == LEADS_TO_A_FULL_PATH, full, "{what}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_click_asks_the_disk_again() {
        let top = tempfile::tempdir().unwrap();
        let (root, outside) = (top.path().join("co"), top.path().join("outside"));
        std::fs::create_dir_all(root.join("d")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(root.join("d/f"), "f").unwrap();
        for (goal, name) in [(outside.as_path(), "out"), (Path::new("/none/x"), "gone"), (Path::new("d/f"), "in")] {
            std::os::unix::fs::symlink(goal, root.join(name)).unwrap();
        }
        let asked =
            |path: &str, windows| refuse_a_full_path(&root, &root.join(path), windows).map_err(|e| e.to_string());
        for (path, on_windows) in [("in", true), ("d/f", true), ("out", false), ("gone", false), ("out/x", false)] {
            assert_eq!(asked(path, false), Ok(()), "{path}");
            assert_eq!(asked(path, true).is_ok(), on_windows, "{path}");
        }
        let folder = |path: &str, windows| folder_of_a_click(&root, &root.join(path), windows).unwrap();
        assert_eq!((folder("d/f", true), folder("d/none/x", false)), (root.join("d"), root.join("d")));
        assert_eq!((folder("out/x", true), folder("out/x", false)), (root.clone(), root.join("out")));
        assert_eq!((folder("gone/x", true), folder("gone/x", false)), (root.clone(), root.clone()));
        let disk = FileOnDisk::of(&root, &root.join("out/x"));
        assert_eq!((disk.found.stands, disk.folder), (Stands::Elsewhere, Some(root.clone())));
    }

    fn request(directory: &str, path: &str) -> DiffRequest {
        DiffRequest {
            directory: PathBuf::from(directory),
            path: path.into(),
            old_path: None,
            kind: sgd_core::DiffKind::Worktree,
            commit: None,
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        }
    }

    fn root() -> String {
        std::env::temp_dir().join("sgd-history-actions-root").display().to_string()
    }

    #[test]
    fn a_file_inside_the_checkout_has_a_full_path() {
        let root = root();
        let path = full_path(&root, &request(&root, "src/lib.rs")).expect("inside");
        assert!(path.ends_with(Path::new("src").join("lib.rs")));
    }

    #[test]
    fn a_path_that_leaves_the_checkout_has_none() {
        let root = root();
        assert!(full_path(&root, &request(&root, "../outside.txt")).is_none());
        assert!(full_path(&root, &request(&root, "src/../../outside.txt")).is_none());
    }

    #[test]
    fn dots_inside_the_checkout_resolve() {
        let root = root();
        let path = full_path(&root, &request(&root, "src/../docs/./readme.md")).expect("inside");
        assert!(path.ends_with(Path::new("docs").join("readme.md")));
        assert!(!path.to_string_lossy().contains(".."));
    }

    #[test]
    fn a_sibling_folder_with_the_same_prefix_is_outside() {
        let root = root();
        let sibling = format!("{root}-other");
        assert!(!is_inside(Path::new(&root), Path::new(&sibling)));
        assert!(is_inside(Path::new(&root), Path::new(&root)));
    }

    // -------------------------------------------------------------------------------------------- write_patch

    /// A disposable checkout with one tracked file edited in the working folder, made with the system Git under a
    /// private configuration (the environment is passed to the child process, never set for this one).
    struct Checkout {
        root: PathBuf,
    }

    impl Checkout {
        fn new(name: &str, content_before: &str, content_after: &str) -> Checkout {
            let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let root = std::env::temp_dir().join(format!("sgd-write-patch-{name}-{}-{unique}", std::process::id()));
            std::fs::create_dir_all(root.join("repo")).unwrap();
            std::fs::write(root.join("gitconfig"), "").unwrap();
            let checkout = Checkout { root };
            checkout.git(&["init", "--quiet", "--initial-branch=main"]);
            for (key, value) in
                [("user.name", "Fixture Author"), ("user.email", "fixture@example.com"), ("core.autocrlf", "false")]
            {
                checkout.git(&["config", key, value]);
            }
            std::fs::write(checkout.repo().join("a.txt"), content_before).unwrap();
            checkout.git(&["add", "-A"]);
            checkout.git(&["commit", "--quiet", "-m", "base"]);
            std::fs::write(checkout.repo().join("a.txt"), content_after).unwrap();
            checkout
        }

        fn repo(&self) -> PathBuf {
            self.root.join("repo")
        }

        fn git(&self, args: &[&str]) {
            // by its full path where the run names one: `git` on `PATH` may be a stand-in that fails (CI's tripwire)
            let git = std::env::var_os("SIMPLE_GIT_DESKTOP_TEST_GIT").filter(|path| !path.is_empty());
            let output = std::process::Command::new(git.unwrap_or_else(|| "git".into()))
                .current_dir(self.repo())
                .env("GIT_CONFIG_GLOBAL", self.root.join("gitconfig"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(args)
                .output()
                .expect("git");
            assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        }

        fn folder(&self) -> PathBuf {
            let folder = self.root.join("out");
            std::fs::create_dir_all(&folder).unwrap();
            folder
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(self.folder())
                .unwrap()
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Checkout {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn export(checkout: &Checkout, target: &Path, cancel: &Cancel) -> anyhow::Result<()> {
        let git = sgd_core::Git::native(Vec::new());
        let location = git.open(&checkout.repo())?;
        write_patch(&git, &location, &request(&checkout.repo().display().to_string(), "a.txt"), target, true, cancel)
    }

    #[test]
    fn write_patch_replaces_an_existing_target_and_leaves_no_temporary_file() {
        let checkout = Checkout::new("replace", "one\n", "one\ntwo\n");
        let target = checkout.folder().join("a.patch");
        std::fs::write(&target, "old patch\n").unwrap();
        export(&checkout, &target, &Cancel::new()).expect("exported");
        let written = std::fs::read_to_string(&target).unwrap();
        assert!(written.starts_with("diff --git a/a.txt b/a.txt"), "{written}");
        assert!(written.contains("+two"));
        assert_eq!(checkout.names(), ["a.patch"], "only the target is left");
    }

    #[test]
    fn a_patch_that_may_not_replace_leaves_a_file_that_is_there() {
        let checkout = Checkout::new("kept", "one\n", "one\ntwo\n");
        let git = sgd_core::Git::native(Vec::new());
        let location = git.open(&checkout.repo()).expect("opened");
        let comparison = request(&checkout.repo().display().to_string(), "a.txt");
        let target = checkout.folder().join("a.patch");
        std::fs::write(&target, "old patch\n").unwrap();
        write_patch(&git, &location, &comparison, &target, false, &Cancel::new()).expect_err("replaced");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old patch\n");
        assert_eq!(checkout.names(), ["a.patch"], "the temporary file is removed");
        let fresh = checkout.folder().join("b.patch");
        write_patch(&git, &location, &comparison, &fresh, false, &Cancel::new()).expect("written");
        assert!(std::fs::read_to_string(&fresh).unwrap().contains("+two"));
    }

    #[test]
    fn a_move_that_fails_leaves_no_empty_file_behind() {
        let checkout = Checkout::new("move_failed", "one\n", "one\ntwo\n");
        let target = checkout.folder().join("a.patch");
        // (there is nothing to rename: the move fails after the name is taken)
        let missing = checkout.folder().join("a.patch.tmp");
        move_into_place(&missing, &target, false).expect_err("moved nothing");
        assert!(checkout.names().is_empty(), "{:?}", checkout.names());
        std::fs::write(&target, "old patch\n").unwrap();
        move_into_place(&missing, &target, false).expect_err("moved over a file");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old patch\n");
    }

    #[test]
    fn a_cancelled_write_patch_keeps_the_existing_target_and_removes_the_temporary_file() {
        let checkout = Checkout::new("cancelled", "one\n", "one\ntwo\n");
        let target = checkout.folder().join("a.patch");
        std::fs::write(&target, "old patch\n").unwrap();
        let cancel = Cancel::new();
        cancel.cancel();
        let error = export(&checkout, &target, &cancel).expect_err("cancelled");
        assert!(sgd_core::is_cancelled(&error), "{error:#}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old patch\n", "the existing patch is kept");
        assert_eq!(checkout.names(), ["a.patch"], "the temporary file is removed");
    }

    #[test]
    fn a_failed_write_patch_keeps_the_existing_target_and_removes_the_temporary_file() {
        // A comparison that cannot be read (the checkout's objects are gone): the export fails before the first byte.
        let checkout = Checkout::new("failed", "one\n", "one\ntwo\n");
        let git = sgd_core::Git::native(Vec::new());
        let location = git.open(&checkout.repo()).expect("opened");
        let target = checkout.folder().join("a.patch");
        std::fs::write(&target, "old patch\n").unwrap();
        let fresh = checkout.folder().join("fresh.patch");
        let missing = request(&checkout.repo().display().to_string(), "a.txt");
        let objects = checkout.repo().join(".git").join("objects");
        let moved = checkout.root.join("objects-moved");
        std::fs::rename(&objects, &moved).expect("objects moved away");
        let first = write_patch(&git, &location, &missing, &target, true, &Cancel::new());
        let second = write_patch(&git, &location, &missing, &fresh, true, &Cancel::new());
        std::fs::rename(&moved, &objects).expect("objects restored");
        first.expect_err("unreadable comparison");
        second.expect_err("unreadable comparison");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old patch\n", "the existing patch is kept");
        assert_eq!(checkout.names(), ["a.patch"], "the temporary file is removed, and no target appears");
    }
}
