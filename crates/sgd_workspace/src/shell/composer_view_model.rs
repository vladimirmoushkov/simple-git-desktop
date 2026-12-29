//! Port of `Shell/ComposerViewModel.cs`.
//!
//! The commit composer: the message (a draft per checkout, kept across view and repository switches and restarts
//! until committed), the identity chip and its picker, the Commit button with its count and enable rule, the
//! summary-length hint, and the unpushed-commit strip with Undo. Writes run through `ChangesActions`. UI thread.
//!
//! Deviations:
//! - An entity. What the C# properties raised (`PropertyChanged`) is `cx.notify()` plus `ComposerEvent`s for the
//!   changes a listener acts on: the editor dialog follows `MessageChanged`, `DraftKeyChanged` and
//!   `CommitStateChanged`, the shell re-evaluates the Commit and Undo commands (and the Commit tooltip) on
//!   `CommitStateChanged`, and the view focuses the message field on `FocusMessageRequested` and opens the picker on
//!   `IdentityPickerRequested`. Getters that read the workspace take `cx: &App`.
//! - The cherry-pick banner (`CherryPickBanner`) sets `set_cherry_pick_owns_commit`: the shell forwards the banner's
//!   `OwnsCommit` whenever it raises `Changed`.
//! - "Settings.Changed" is the settings entity's `SettingsChanged` event.
//! - The drafts load on a worker and apply when done, as C#'s `LoadAsync().ContinueWith(OnDraftsLoaded)`.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::FutureExt as _;
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Subscription, Task};
use sgd_core::{Cancel, CancelOnDrop, ConfiguredAuthor, MERGE_IN_PROGRESS, WriteKind};
use unicode_segmentation::UnicodeSegmentation;

use crate::operations::{OperationError, OperationEvent, OperationTracker};
use crate::settings::{
    CommitIdentities, ConfiguredGitAuthor, GitIdentity, PathKeys, RepositoryIdentityChoice, SettingsChanged,
    SettingsStore,
};
use crate::workflow::{
    ChangesEvent, ChangesWorkflow, CommitIdentity, CommitItem, ComparisonEvent, ComposerIdentity, DraftStore,
    WorkspaceController, WorkspaceEvent, WorkspaceSession,
};

/// The summary (first line) is flagged when it is longer than this many characters (C#: `SummaryLimit`).
pub const SUMMARY_LIMIT: usize = 72;

/// The command the picker's last entry runs (C#: `SettingsCommands.EditIdentities`).
pub const EDIT_IDENTITIES_COMMAND: &str = "settings.identities";

/// One entry of the identity picker. C#: `IdentityOption`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityOption {
    pub label: String,
    pub detail: Option<String>,
    pub choice: Option<RepositoryIdentityChoice>,
    pub is_checked: bool,
    pub is_separator: bool,
    pub command_id: Option<&'static str>,
}

impl IdentityOption {
    fn new(label: &str, detail: Option<String>, choice: Option<RepositoryIdentityChoice>, is_checked: bool) -> Self {
        Self { label: label.into(), detail, choice, is_checked, is_separator: false, command_id: None }
    }

    fn separator() -> Self {
        Self {
            label: String::new(),
            detail: None,
            choice: None,
            is_checked: false,
            is_separator: true,
            command_id: None,
        }
    }

    pub fn is_command(&self) -> bool {
        self.command_id.is_some()
    }
}

/// What listeners of the composer act on (see the module's deviations).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerEvent {
    /// The message text changed (an edit, another checkout's draft, a cleared draft).
    MessageChanged,
    /// The open checkout, and with it the draft, changed.
    DraftKeyChanged,
    /// `can_commit`, the Commit button's text or the Undo state may have changed.
    CommitStateChanged,
    /// The composer wants keyboard focus in the message field (after Undo, after the editor).
    FocusMessageRequested,
    /// The chip asks for the picker (the view opens it at the chip).
    IdentityPickerRequested,
}

/// The Git folder, HEAD, whether only a local commit is asked for, the upstream's name and its commit.
type PendingKey = (String, String, bool, Option<String>, Option<String>);

/// The message of a merge in progress, offered for one checkout.
struct MergeOffer {
    text: String,
    /// What the merge it was read for brings in: another merge's message is offered anew.
    heads: Vec<String>,
    /// The person took it out of the box: not offered again while Git's message stays the same.
    declined: bool,
}

/// C#: `ComposerViewModel`.
pub struct ComposerViewModel {
    workspace: Entity<WorkspaceController>,
    changes: Entity<ChangesWorkflow>,
    settings: Entity<SettingsStore>,
    operations: Entity<OperationTracker>,
    drafts: Arc<DraftStore>,
    message: String,
    draft_key: Option<String>,
    draft_revision: u64,
    git_author: Option<ConfiguredGitAuthor>,
    git_author_error: Option<String>,
    author_for: Option<String>,
    author_read_at: Option<Instant>,
    author_generation: u64,
    author_task: Option<Task<()>>,
    identity: ComposerIdentity,
    choice: RepositoryIdentityChoice,
    pending: Option<Arc<CommitItem>>,
    pending_key: Option<PendingKey>,
    /// Reads which commit the upstream is at.
    pending_check: Option<Task<()>>,
    pending_generation: u64,
    pending_task: Option<Task<()>>,
    is_committing: bool,
    recent_commit: Option<String>,
    cherry_pick_owns_commit: bool,
    /// By draft key. An offered message is in the box but is no draft: nothing saves it until the person edits it.
    merge_offers: HashMap<String, MergeOffer>,
    merge_task: Option<Task<()>>,
    after_comparison: Option<Task<()>>,
    after_comparison_generation: u64,
    drafts_task: Option<Task<()>>,
    /// When the drafts file was last read again after a failure (a retry is made at most every two seconds).
    drafts_tried_at: Option<Instant>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ComposerEvent> for ComposerViewModel {}

impl ComposerViewModel {
    pub fn new(
        workspace: Entity<WorkspaceController>,
        settings: Entity<SettingsStore>,
        operations: Entity<OperationTracker>,
        cx: &mut Context<Self>,
    ) -> Self {
        let changes = workspace.read(cx).changes().clone();
        let file = settings.read(cx).location().file.clone();
        let drafts = Arc::new(DraftStore::new((!file.as_os_str().is_empty()).then(|| DraftStore::path_beside(&file))));
        let load = {
            let drafts = drafts.clone();
            cx.background_spawn(crate::threading::caught(async move { drafts.load() }))
        };
        let operations_for_drafts = operations.clone();
        let drafts_task = Some(cx.spawn(async move |this, cx| {
            let loaded = load.await;
            this.update(cx, |this, cx| match loaded {
                Ok(Ok(())) => this.on_drafts_loaded(cx),
                // A draft that was not read is not shown as empty: the error says so, and no draft is put in the box.
                // Nothing is written to the drafts file until a later read succeeds (`read_drafts_again`): the
                // messages of the other checkouts in it would be lost.
                Ok(Err(reason)) => {
                    this.drafts_task = None;
                    this.drafts.block_saving();
                    this.drafts_tried_at = Some(Instant::now());
                    operations_for_drafts.update(cx, |tracker, cx| tracker.report_error(not_saved(&reason), cx));
                }
                Err(error) => {
                    this.drafts_task = None;
                    this.drafts.block_saving();
                    this.drafts_tried_at = Some(Instant::now());
                    let reason = format!("an internal error: {}", error.detail());
                    operations_for_drafts.update(cx, |tracker, cx| tracker.report_error(not_saved(&reason), cx));
                }
            })
            .ok();
        }));
        let subscriptions = vec![
            cx.subscribe(&changes, |this, _, event: &ChangesEvent, cx| {
                // C#: the Staged and HasConflicts property changes.
                if *event == ChangesEvent::ListsApplied {
                    this.raise_commit_state(cx);
                }
            }),
            cx.observe(&workspace, |this, _, cx| this.on_workspace_changed(cx)),
            cx.subscribe(&workspace, |this, _, event: &WorkspaceEvent, cx| match event {
                // After the first comparison of a newly opened checkout (R32 defers these reads behind the preview too).
                WorkspaceEvent::Opened => {
                    this.after_first_comparison(cx);
                    this.read_drafts_again(false, cx);
                    this.read_merge_message(cx);
                }
                WorkspaceEvent::Refreshed { .. } => {
                    this.read_merge_message(cx);
                    this.read_author(false, cx);
                    this.update_pending(cx);
                    this.read_drafts_again(false, cx);
                }
                _ => {}
            }),
            cx.subscribe(&settings, |this, _, _: &SettingsChanged, cx| {
                this.update_identity(cx);
                cx.notify();
            }),
            cx.subscribe(&operations, |_, _, _: &OperationEvent, cx| cx.notify()),
            // The app is closing (the last window closed, or Quit): what was typed in the last moments is written now,
            // GPUI waits for this up to its shutdown time. A store that could not read its file reads it again first.
            cx.on_app_quit({
                let drafts = drafts.clone();
                move |this, cx| {
                    // (first: a commit that ends from here on writes the drafts itself, without its message)
                    drop(this.operations.update(cx, |operations, cx| operations.settle_at_quit(cx)));
                    let drafts = drafts.clone();
                    cx.background_spawn(crate::threading::caught(async move { drafts.flush() }).map(drop))
                }
            }),
        ];
        ComposerViewModel {
            workspace,
            changes,
            settings,
            operations,
            drafts,
            message: String::new(),
            draft_key: None,
            draft_revision: 0,
            git_author: None,
            git_author_error: None,
            author_for: None,
            author_read_at: None,
            author_generation: 0,
            author_task: None,
            identity: ComposerIdentity::reading(),
            choice: RepositoryIdentityChoice::Automatic,
            pending: None,
            pending_key: None,
            pending_check: None,
            pending_generation: 0,
            pending_task: None,
            is_committing: false,
            recent_commit: None,
            cherry_pick_owns_commit: false,
            merge_offers: HashMap::new(),
            merge_task: None,
            after_comparison: None,
            after_comparison_generation: 0,
            drafts_task,
            drafts_tried_at: None,
            _subscriptions: subscriptions,
        }
    }

    /// The commit message drafts (the shell flushes them when the window closes).
    /// How often typing may read the drafts file again while it could not be read.
    pub const DRAFTS_RETRY: Duration = Duration::from_secs(2);

    pub fn drafts(&self) -> &Arc<DraftStore> {
        &self.drafts
    }

    fn session<'a>(&self, cx: &'a App) -> Option<&'a Rc<WorkspaceSession>> {
        self.workspace.read(cx).session()
    }

    // ------------------------------------------------------------------ message and draft

    /// The commit message of the open checkout (its draft).
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The user edited the message: stores the draft.
    pub fn set_message(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.message == text {
            return;
        }
        self.message = text.to_string();
        self.draft_revision += 1;
        if let Some(key) = &self.draft_key {
            self.drafts.set(key, &self.message);
            if let Some(offer) = self.merge_offers.get_mut(key) {
                offer.declined = self.message.trim().is_empty();
            }
        }
        // typing while the saved messages cannot be read: look again (the lock may be gone), and say so if not
        self.read_drafts_again(true, cx);
        self.raise_message_state(cx);
    }

    /// Bumped by every edit; a commit clears the draft only if it is unchanged since submission.
    pub fn draft_revision(&self) -> u64 {
        self.draft_revision
    }

    /// The draft key of the open checkout (its Git directory), or `None`.
    pub fn draft_key(&self) -> Option<&str> {
        self.draft_key.as_deref()
    }

    pub fn request_message_focus(&mut self, cx: &mut Context<Self>) {
        cx.emit(ComposerEvent::FocusMessageRequested);
    }

    /// The first line of the message, trimmed.
    pub fn summary(&self) -> &str {
        self.message.split('\n').next().unwrap_or("").trim()
    }

    pub fn summary_length(&self) -> usize {
        self.summary().graphemes(true).count()
    }

    pub fn is_summary_long(&self) -> bool {
        self.summary_length() > SUMMARY_LIMIT
    }

    /// "Summary 46 / 72"; shown under the field only when the summary is too long, always in the editor.
    pub fn summary_hint(&self) -> String {
        format!("Summary {} / {SUMMARY_LIMIT}", self.summary_length())
    }

    pub fn staged_hint(&self, cx: &App) -> String {
        match self.changes.read(cx).staged().len() {
            0 if self.is_merging(cx) => "Nothing staged: the commit records the merge".to_string(),
            0 => "Nothing staged".to_string(),
            1 => "1 file staged".to_string(),
            count => format!("{} files staged", crate::workflow::group(count)),
        }
    }

    /// A draft is waiting for the checkout `key` (the box, or the stored draft of another checkout).
    pub fn has_draft(&self, key: &str) -> bool {
        match &self.draft_key {
            Some(current) if PathKeys::same(Some(key), Some(current)) => {
                !self.message.trim().is_empty() && !self.is_offered(current)
            }
            _ => !self.drafts.get(key).trim().is_empty(),
        }
    }

    /// Stores `text` as the draft of the checkout `key` (maybe not the open one: it changed meanwhile).
    pub fn store_draft(&mut self, key: &str, text: &str, only_if_empty: bool, cx: &mut Context<Self>) {
        let open = self.draft_key.as_deref().is_some_and(|current| PathKeys::same(Some(key), Some(current)));
        if open {
            if !only_if_empty || self.message.trim().is_empty() || self.is_offered(key) {
                self.set_message(text, cx);
            }
            return;
        }
        if !only_if_empty || self.drafts.get(key).trim().is_empty() {
            self.drafts.set(key, text);
        }
    }

    /// After a commit: clears the submitted draft unless it was edited meanwhile (R32's revision rule).
    pub fn clear_submitted_draft(&mut self, key: &str, submitted: &str, revision: u64, cx: &mut Context<Self>) {
        let open = self.draft_key.as_deref().is_some_and(|current| PathKeys::same(Some(key), Some(current)));
        if open {
            if self.draft_revision == revision && self.message == submitted {
                self.set_message("", cx);
            }
            return;
        }
        self.drafts.remove_if_is(key, submitted);
    }

    /// A repository was removed from the list: its unsent messages are forgotten (every checkout of it). The open
    /// checkout's message is cleared too if it belongs to that repository.
    pub fn forget_repository(&mut self, common_directory: &str, cx: &mut Context<Self>) {
        self.drafts.remove_repository(common_directory);
        let open = self.session(cx).map(|session| session.location.common_directory.to_string_lossy().into_owned());
        if open.is_some_and(|open| PathKeys::same(Some(&open), Some(common_directory))) {
            self.set_message_from_draft("", cx);
        }
    }

    /// After a read of the drafts file failed, the next refresh tries again (quietly): once it succeeds the saved drafts
    /// are merged in and saving starts.
    fn read_drafts_again(&mut self, by_typing: bool, cx: &mut Context<Self>) {
        if !self.drafts.is_saving_blocked() || self.drafts_task.is_some() {
            return;
        }
        // a refresh or an opening asks rarely; typing asks at most every two seconds
        if by_typing && self.drafts_tried_at.is_some_and(|at| at.elapsed() < Self::DRAFTS_RETRY) {
            return;
        }
        self.drafts_tried_at = Some(Instant::now());
        let drafts = self.drafts.clone();
        let operations = self.operations.clone();
        let load = cx.background_spawn(crate::threading::caught(async move { drafts.load() }));
        self.drafts_task = Some(cx.spawn(async move |this, cx| {
            let loaded = load.await;
            this.update(cx, |this, cx| {
                this.drafts_task = None;
                match loaded {
                    Ok(Ok(())) => {
                        this.on_drafts_loaded(cx);
                        let drafts = this.drafts.clone();
                        cx.background_spawn(crate::threading::caught(async move { drafts.flush() })).detach();
                    }
                    // still not readable (or a panic): said again, so the notice is not gone while the messages are
                    // still not saved
                    Ok(Err(reason)) => {
                        this.drafts.block_saving();
                        operations.update(cx, |tracker, cx| tracker.report_error(not_saved(&reason), cx));
                    }
                    Err(error) => {
                        this.drafts.block_saving();
                        let reason = format!("an internal error: {}", error.detail());
                        operations.update(cx, |tracker, cx| tracker.report_error(not_saved(&reason), cx));
                    }
                }
            })
            .ok();
        }));
    }

    fn on_drafts_loaded(&mut self, cx: &mut Context<Self>) {
        self.drafts_task = None;
        // an earlier session could not save what was typed at its close: say where it went, once (the start's read and
        // the retry's both come here)
        let copies = self.drafts.take_recovered_copies();
        if !copies.is_empty() {
            self.operations
                .update(cx, |tracker, cx| tracker.show_notice(Some(recovered_copies(&copies).into()), Vec::new(), cx));
        }
        // The checkout opened before the drafts file was read: show its draft unless the user has typed already.
        if let Some(key) = self.draft_key.clone()
            && (self.message.is_empty() || self.is_offered(&key))
        {
            let saved = self.drafts.get(&key);
            if !saved.is_empty() {
                self.set_message_from_draft(&saved, cx);
            }
        }
    }

    fn set_message_from_draft(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.message == text {
            return;
        }
        self.message = text.to_string();
        self.draft_revision += 1;
        self.raise_message_state(cx);
    }

    // ------------------------------------------------------------------ the message of a merge

    /// The box holds what was offered for the checkout `key`, unchanged.
    fn is_offered(&self, key: &str) -> bool {
        self.merge_offers.get(key).is_some_and(|offer| offer.text == self.message)
    }

    fn is_merging(&self, cx: &App) -> bool {
        self.session(cx).is_some_and(|session| session.status.operation.as_deref() == Some(MERGE_IN_PROGRESS))
    }

    /// While a merge is in progress, puts Git's message for it into an empty box; once it is over (committed, aborted,
    /// here or elsewhere), takes an unchanged one out again.
    fn read_merge_message(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx).cloned() else { return };
        let key = session.location.git_directory.to_string_lossy().into_owned();
        if !self.is_merging(cx) {
            self.merge_task = None;
            self.withdraw_merge_message(&key, cx);
            return;
        }
        let heads = session.status.merge_heads.clone();
        let git = session.git.clone();
        let location = session.location.clone();
        // Another merge than the offer's: its message must not stay in the box, not even until the new one is read.
        if self.merge_offers.get(&key).is_some_and(|offer| offer.heads != heads) {
            self.withdraw_merge_message(&key, cx);
        }
        let read = cx.background_spawn(crate::threading::caught(async move { git.read_merge_message(&location) }));
        self.merge_task = Some(cx.spawn(async move |this, cx| {
            // A message that cannot be read is not offered; the commit itself reports what is wrong with the files.
            let Ok(Ok(text)) = read.await else { return };
            this.update(cx, |this, cx| this.offer_merge_message(&key, heads, text, cx)).ok();
        }));
    }

    fn offer_merge_message(&mut self, key: &str, heads: Vec<String>, text: Option<String>, cx: &mut Context<Self>) {
        let open = self.draft_key.as_deref().is_some_and(|current| PathKeys::same(Some(key), Some(current)));
        if !open {
            return;
        }
        let Some(text) = text else {
            self.withdraw_merge_message(key, cx);
            return;
        };
        let previous = self.merge_offers.remove(key);
        let declined = previous.as_ref().is_some_and(|offer| offer.declined && offer.text == text);
        // an empty box, or the message of an earlier merge as it was offered
        let free = self.message.is_empty() || previous.is_some_and(|offer| offer.text == self.message);
        self.merge_offers.insert(key.to_string(), MergeOffer { text: text.clone(), heads, declined });
        if free && !declined && self.drafts.get(key).is_empty() {
            self.set_message_from_draft(&text, cx);
        }
    }

    fn withdraw_merge_message(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(offer) = self.merge_offers.remove(key) else { return };
        let open = self.draft_key.as_deref().is_some_and(|current| PathKeys::same(Some(key), Some(current)));
        if open && self.message == offer.text {
            self.drafts.remove(key);
            self.set_message_from_draft("", cx);
        }
    }

    // ------------------------------------------------------------------ commit enablement

    /// The branch a commit goes to, as the Commit button names it: the status's branch (an unborn branch has its name
    /// too), or `None` on a detached HEAD, in a bare repository and with nothing open.
    pub fn commit_branch(&self, cx: &App) -> Option<String> {
        self.session(cx).filter(|session| session.location.worktree_path.is_some())?.status.branch.clone()
    }

    /// A commit would be made on a detached HEAD.
    pub fn is_commit_detached(&self, cx: &App) -> bool {
        self.session(cx)
            .is_some_and(|session| session.location.worktree_path.is_some() && session.status.branch.is_none())
    }

    /// A commit from the composer is being written.
    pub fn is_committing(&self) -> bool {
        self.is_committing
    }

    pub fn set_committing(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.is_committing != value {
            self.is_committing = value;
            self.raise_commit_state(cx);
        }
    }

    /// The Commit button's text: "Commit to feature/x", "Commit (detached HEAD)", "Committing…" while the commit is
    /// written, and "Commit" with nothing open. The view shows it as `commit_access_prefix` followed by the branch,
    /// which trims in the middle.
    pub fn commit_text(&self, cx: &App) -> String {
        if self.is_committing {
            "Committing…".to_string()
        } else if let Some(branch) = self.commit_branch(cx) {
            format!("Commit to {branch}")
        } else if self.is_commit_detached(cx) {
            "Commit (detached HEAD)".to_string()
        } else {
            "Commit".to_string()
        }
    }

    /// The text before the branch, with the access key (Alt+M): "Co_mmit to", "Co_mmit (detached HEAD)",
    /// "Co_mmitting…".
    pub fn commit_access_prefix(&self, cx: &App) -> &'static str {
        if self.is_committing {
            "Co_mmitting…"
        } else if self.commit_branch(cx).is_some() {
            "Co_mmit to"
        } else if self.is_commit_detached(cx) {
            "Co_mmit (detached HEAD)"
        } else {
            "Co_mmit"
        }
    }

    /// The branch part of the button (empty while committing, on a detached HEAD and with nothing open).
    pub fn commit_branch_text(&self, cx: &App) -> String {
        if self.is_committing { String::new() } else { self.commit_branch(cx).unwrap_or_default() }
    }

    pub fn has_commit_branch_text(&self, cx: &App) -> bool {
        !self.commit_branch_text(cx).is_empty()
    }

    /// The button's accessible name: "Commit 4 files to feature/x", "Commit 1 file (detached HEAD)", "Committing…".
    pub fn commit_accessible_name(&self, cx: &App) -> String {
        if self.is_committing {
            return "Committing…".to_string();
        }
        let target = match self.commit_branch(cx) {
            Some(branch) => format!(" to {branch}"),
            None if self.is_commit_detached(cx) => " (detached HEAD)".to_string(),
            None => String::new(),
        };
        self.commit_files_text(cx) + &target
    }

    /// The Commit command's description (its tooltip adds the shortcut): "Commit 4 staged files to feature/x",
    /// "Commit 1 staged file (detached HEAD)". Shown while Commit is enabled; otherwise the tooltip says why it is not.
    pub fn commit_description(&self, cx: &App) -> String {
        let files = match self.changes.read(cx).staged().len() {
            0 if self.is_merging(cx) => "Commit the merge".to_string(),
            0 => "Commit the staged files".to_string(),
            1 => "Commit 1 staged file".to_string(),
            count => format!("Commit {} staged files", crate::workflow::group(count)),
        };
        files
            + &match self.commit_branch(cx) {
                Some(target) => format!(" to {target}"),
                None if self.is_commit_detached(cx) => " (detached HEAD)".to_string(),
                None => String::new(),
            }
    }

    /// "Commit 3 files": the expanded editor's primary button, which has no room to trim a branch name.
    pub fn commit_files_text(&self, cx: &App) -> String {
        match self.changes.read(cx).staged().len() {
            0 => "Commit".to_string(),
            1 => "Commit 1 file".to_string(),
            count => format!("Commit {} files", crate::workflow::group(count)),
        }
    }

    /// Why Commit is disabled right now (its tooltip), or `None` when it can commit.
    pub fn commit_blocked_reason(&self, cx: &App) -> Option<String> {
        let Some(session) = self.session(cx) else { return Some("Open a repository first".into()) };
        if session.location.worktree_path.is_none() {
            return Some("A bare repository has no working tree to commit from".into());
        }
        if let Some(reason) = session.write_blocked(WriteKind::Commit) {
            return Some(reason);
        }
        if self.cherry_pick_owns_commit {
            return Some("Continue the cherry-pick instead: it commits with the original message".into());
        }
        let changes = self.changes.read(cx);
        if changes.has_conflicts() {
            return Some("Resolve the conflicts before committing".into());
        }
        // As `git commit`: a merge is committed with nothing staged too (resolved to what HEAD has).
        if changes.staged().is_empty() && !self.is_merging(cx) {
            return Some("Stage the files to commit".into());
        }
        if self.message.trim().is_empty() {
            return Some("Write a commit message".into());
        }
        if !self.identity.is_usable() {
            return Some(
                if self.git_author.is_none() && self.git_author_error.is_none() {
                    "Reading the commit identity…"
                } else {
                    "Choose a commit identity"
                }
                .into(),
            );
        }
        None
    }

    pub fn can_commit(&self, cx: &App) -> bool {
        self.commit_blocked_reason(cx).is_none()
    }

    /// The cherry-pick banner owns the commit while a cherry-pick without a commit waits (the shell forwards the banner's `OwnsCommit`).
    pub fn set_cherry_pick_owns_commit(&mut self, owns: bool, cx: &mut Context<Self>) {
        if self.cherry_pick_owns_commit != owns {
            self.cherry_pick_owns_commit = owns;
            self.raise_commit_state(cx);
        }
    }

    fn raise_message_state(&mut self, cx: &mut Context<Self>) {
        cx.emit(ComposerEvent::MessageChanged);
        self.raise_commit_state(cx);
    }

    fn raise_commit_state(&mut self, cx: &mut Context<Self>) {
        cx.emit(ComposerEvent::CommitStateChanged);
        cx.notify();
    }

    // ------------------------------------------------------------------ identity

    pub fn identity(&self) -> &ComposerIdentity {
        &self.identity
    }

    pub fn choice(&self) -> &RepositoryIdentityChoice {
        &self.choice
    }

    pub fn has_identity(&self) -> bool {
        self.identity.is_usable()
    }

    pub fn identity_name(&self) -> String {
        match &self.identity.identity {
            Some(identity) if self.identity.is_usable() => identity.name.clone(),
            _ => "No commit identity".to_string(),
        }
    }

    pub fn identity_email(&self) -> String {
        self.identity.identity.as_ref().map(|identity| identity.email.clone()).unwrap_or_default()
    }

    pub fn identity_initials(&self) -> String {
        let name =
            if self.identity.is_usable() { self.identity.identity.as_ref().map(|i| i.name.as_str()) } else { None };
        CommitIdentity::initials(name)
    }

    /// "Name <email>" and where it comes from (R32's tooltip), or the read error.
    pub fn identity_tooltip(&self) -> String {
        match &self.git_author_error {
            Some(error) => format!(
                "{}\n{}\nGit configuration could not be read: {error}",
                self.identity.display(),
                self.identity.source
            ),
            None => format!("{}\n{}", self.identity.display(), self.identity.source),
        }
    }

    /// Accessible name of the chip.
    pub fn identity_accessible_name(&self) -> String {
        format!("Commit identity: {}", self.identity.display())
    }

    /// The picker: Automatic (with what it resolves to), App default (when set; it follows later changes), the saved
    /// profiles, then Edit identities… (the settings feature's command). Rules and storage: `CommitIdentities`.
    pub fn identity_options(&self, cx: &App) -> Vec<IdentityOption> {
        let settings = self.settings.read(cx).current();
        let app_default = CommitIdentities::default_identity(settings);
        let common = self.session(cx).map(|session| session.location.common_directory.to_string_lossy().into_owned());
        let automatic = match &common {
            Some(common) => ComposerIdentity::preview(
                settings,
                common,
                &self.git_author.clone().unwrap_or_else(empty_author),
                RepositoryIdentityChoice::Automatic,
            ),
            None => ComposerIdentity::reading(),
        };
        let mut options = vec![IdentityOption::new(
            "Automatic",
            Some(if automatic.is_usable() {
                format!("{} · {}", automatic.display(), automatic.source)
            } else {
                automatic.source.clone()
            }),
            Some(RepositoryIdentityChoice::Automatic),
            matches!(self.choice, RepositoryIdentityChoice::Automatic),
        )];
        if let Some(app_default) = &app_default {
            options.push(IdentityOption::new(
                "App default",
                Some(CommitIdentities::caption(app_default)),
                Some(RepositoryIdentityChoice::AppDefault),
                matches!(self.choice, RepositoryIdentityChoice::AppDefault),
            ));
        }
        let mut profiles = CommitIdentity::profiles(settings);
        if let RepositoryIdentityChoice::Profile(chosen) = &self.choice
            && !profiles.contains(chosen)
        {
            profiles.insert(0, chosen.clone());
        }
        if !profiles.is_empty() {
            options.push(IdentityOption::separator());
        }
        for profile in profiles {
            let checked = matches!(&self.choice, RepositoryIdentityChoice::Profile(chosen) if *chosen == profile);
            let (label, email) = (profile.name.clone(), profile.email.clone());
            options.push(IdentityOption::new(
                &label,
                Some(email),
                Some(RepositoryIdentityChoice::Profile(profile)),
                checked,
            ));
        }
        options.push(IdentityOption::separator());
        let mut edit = IdentityOption::new("Edit identities…", None, None, false);
        edit.command_id = Some(EDIT_IDENTITIES_COMMAND);
        options.push(edit);
        options
    }

    /// The chip asks for the picker (the view opens it at the chip).
    pub fn request_identity_picker(&mut self, cx: &mut Context<Self>) {
        cx.emit(ComposerEvent::IdentityPickerRequested);
        cx.notify();
    }

    /// Stores the choice for this repository (persists across restarts) and re-resolves.
    pub fn choose(&mut self, choice: RepositoryIdentityChoice, cx: &mut Context<Self>) {
        let Some(common) =
            self.session(cx).map(|session| session.location.common_directory.to_string_lossy().into_owned())
        else {
            return;
        };
        self.settings.update(cx, |settings, cx| {
            settings.update_in(cx, |settings| CommitIdentities::set_choice(settings, &common, choice));
        });
        self.update_identity(cx);
        cx.notify();
    }

    /// Re-reads Git's configured author (on open; on refresh at most every 10 s).
    fn read_author(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx).cloned() else { return };
        let checkout = session.location.clone();
        let key = checkout.git_directory.to_string_lossy().into_owned();
        let now = cx.background_executor().now();
        let known = self.author_for.as_deref() == Some(key.as_str());
        if !force && known && self.author_read_at.is_some_and(|at| now.duration_since(at) < Duration::from_secs(10)) {
            return;
        }
        if force || !known {
            self.git_author = None;
            self.git_author_error = None;
            self.update_identity(cx);
        }
        self.author_for = Some(key.clone());
        self.author_read_at = Some(now);
        self.author_generation += 1;
        let generation = self.author_generation;
        let git = session.git.clone();
        let read =
            cx.background_spawn(crate::threading::guarded_read(async move { git.configured_author(Some(&checkout)) }));
        self.author_task = Some(cx.spawn(async move |this, cx| {
            let result: anyhow::Result<ConfiguredAuthor> = read.await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if generation != this.author_generation {
                    return;
                }
                match result {
                    Ok(author) => {
                        let open = this.session(cx).map(|s| s.location.git_directory.to_string_lossy().into_owned());
                        if open.as_deref() != Some(key.as_str()) {
                            return;
                        }
                        this.git_author = Some(author.into());
                        this.git_author_error = None;
                        this.update_identity(cx);
                    }
                    Err(error) if sgd_core::is_cancelled(&error) => {}
                    Err(error) => {
                        this.git_author = Some(empty_author());
                        this.git_author_error = Some(OperationError::from_error(&error, None).summary);
                        this.update_identity(cx);
                    }
                }
            })
            .ok();
        }));
    }

    fn update_identity(&mut self, cx: &mut Context<Self>) {
        let settings = self.settings.read(cx).current();
        let session = self.session(cx).cloned();
        self.choice = match &session {
            Some(session) => {
                CommitIdentities::choice_for(settings, &session.location.common_directory.to_string_lossy())
            }
            None => RepositoryIdentityChoice::Automatic,
        };
        // While Git's author is unknown only a saved profile or a set app default is certain.
        self.identity = match &session {
            None => ComposerIdentity::reading(),
            Some(session) => {
                let certain = matches!(self.choice, RepositoryIdentityChoice::Profile(_))
                    || self.choice == RepositoryIdentityChoice::AppDefault
                        && CommitIdentities::default_identity(settings).is_some();
                if self.git_author.is_none() && self.git_author_error.is_none() && !certain {
                    ComposerIdentity::reading()
                } else {
                    ComposerIdentity::resolve(
                        settings,
                        &session.location.common_directory.to_string_lossy(),
                        &self.git_author.clone().unwrap_or_else(empty_author),
                    )
                }
            }
        };
        self.raise_commit_state(cx);
    }

    // ------------------------------------------------------------------ unpushed-commit strip

    /// The newest unpushed commit, shown in a strip with Undo (`None` hides the strip).
    pub fn pending_commit(&self) -> Option<&Arc<CommitItem>> {
        self.pending.as_ref()
    }

    fn set_pending(&mut self, pending: Option<Arc<CommitItem>>, cx: &mut Context<Self>) {
        let same = match (&self.pending, &pending) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.pending = pending;
            self.raise_commit_state(cx);
        }
    }

    pub fn has_pending_commit(&self) -> bool {
        self.pending.is_some()
    }

    pub fn pending_caption(&self, cx: &App) -> String {
        let Some(pending) = &self.pending else { return String::new() };
        let published = self.session(cx).is_some_and(|session| session.status.upstream.is_some());
        let age = pending.age(self.workspace.read(cx).clock().now());
        format!("{} · {age}", if published { "Not pushed" } else { "Not published" })
    }

    pub fn pending_tooltip(&self) -> String {
        match &self.pending {
            Some(pending) => {
                format!("{} · {}\n{} · {}", pending.short_id, pending.subject, pending.author, pending.absolute_date)
            }
            None => String::new(),
        }
    }

    /// Undo is possible: the strip shows HEAD of a branch, nothing is being written, no merge or rebase is in
    /// progress.
    pub fn can_undo(&self, cx: &App) -> bool {
        let Some(pending) = &self.pending else { return false };
        !self.operations.read(cx).is_writing()
            && self.undo_not_offered(cx).is_none()
            && self.session(cx).is_some_and(|session| {
                !session.is_detached()
                    && session.status.operation.is_none()
                    && session.status.head.as_deref() == Some(pending.commit.id.as_str())
            })
    }

    /// Why this repository offers no undo (the built-in engine only reads it), or `None`.
    pub fn undo_not_offered(&self, cx: &App) -> Option<String> {
        self.session(cx)?.write_blocked(WriteKind::UndoCommit)
    }

    /// What Undo will actually do (inconsistency 5: it depends on the index), or why this repository does not offer it.
    pub fn undo_tooltip(&self, cx: &App) -> String {
        if let Some(reason) = self.undo_not_offered(cx) {
            return reason;
        }
        match &self.pending {
            None => "Undo the latest local commit".to_string(),
            Some(pending) if !self.changes.read(cx).staged().is_empty() => {
                format!("Undo “{}”. Its changes are staged together with the files already staged.", pending.subject)
            }
            Some(pending) => {
                format!("Undo “{}”. Its changes return to Unstaged; the files are not touched.", pending.subject)
            }
        }
    }

    /// The commit this session made (it shows in the strip even when the branch tracks a remote).
    pub fn recent_commit(&self) -> Option<&str> {
        self.recent_commit.as_deref()
    }

    pub fn set_recent_commit(&mut self, commit: Option<String>) {
        self.recent_commit = commit;
    }

    /// R32's eligibility: a branch with a HEAD and either no upstream, commits ahead of it, or this session's own commit
    /// at HEAD. With an upstream the strip shows only while HEAD is no ancestor of it, so it leaves once the commit is on
    /// the upstream, after a push and a refresh (QA Linux D1). Identical requests are not read again.
    pub fn update_pending(&mut self, cx: &mut Context<Self>) {
        let session = self.session(cx).cloned();
        let eligible = session.as_ref().and_then(|session| {
            let status = &session.status;
            let head = status.head.as_ref()?;
            status.branch.as_ref()?;
            (status.upstream.is_none() || status.ahead > 0 || Some(head) == self.recent_commit.as_ref())
                .then(|| (session.clone(), head.clone()))
        });
        let Some((session, head)) = eligible else {
            self.pending_check = None;
            self.forget_pending(cx);
            return;
        };
        let status = &session.status;
        let local_only = status.upstream.is_none() && Some(&head) != self.recent_commit.as_ref();
        let tracked = status.upstream.is_some();
        let mut key: PendingKey = (
            session.location.git_directory.to_string_lossy().into_owned(),
            head.clone(),
            local_only,
            status.upstream.clone(),
            None,
        );
        if self.pending_key.as_ref().is_some_and(|before| before.1 != head)
            || self.pending.as_ref().is_some_and(|pending| pending.commit.id != head)
        {
            self.forget_pending(cx);
        }
        self.pending_check = None;
        if !tracked {
            self.read_pending(session, head, key, cx);
            return;
        }
        // Whether the upstream has the commit can take seconds in a long history: asked again only when the upstream moved. (The
        // number of commits ahead does not say that: it can be too high where commit dates are out of order.)
        let (git, checkout) = (session.git.clone(), session.location.clone());
        let read = cx.background_spawn(crate::threading::guarded_read(async move { git.read_sync_tips(&checkout) }));
        self.pending_check = Some(cx.spawn(async move |this, cx| {
            let tips = read.await;
            this.update(cx, |this, cx| match tips {
                Ok(tips) => {
                    key.4 = tips.upstream;
                    this.read_pending(session, head, key, cx);
                }
                Err(error) if sgd_core::is_cancelled(&error) => {}
                Err(error) if sgd_core::busy(&error).is_some() => this.pending_busy(cx),
                Err(_) => this.forget_pending(cx),
            })
            .ok();
        }));
    }

    fn forget_pending(&mut self, cx: &mut Context<Self>) {
        self.pending_generation += 1;
        self.pending_task = None;
        self.pending_key = None;
        self.set_pending(None, cx);
    }

    /// The repository was busy: the strip stays as it is (it shows the commit at HEAD or nothing) and is read again
    /// with the next refresh.
    fn pending_busy(&mut self, cx: &mut Context<Self>) {
        self.pending_key = None;
        self.workspace.update(cx, |workspace, cx| workspace.read_again_later(cx));
    }

    /// Reads the strip's commit, unless `key` says that it is read or being read.
    fn read_pending(&mut self, session: Rc<WorkspaceSession>, head: String, key: PendingKey, cx: &mut Context<Self>) {
        if self.pending_key.as_ref() == Some(&key) {
            return;
        }
        let (local_only, tracked) = (key.2, key.3.is_some());
        self.pending_key = Some(key);
        self.pending_generation += 1;
        let generation = self.pending_generation;
        let (git, checkout) = (session.git.clone(), session.location.clone());
        let directory = checkout.git_directory.to_string_lossy().into_owned();
        let read_head = head.clone();
        // (a walk through a long history ends when the task is given up)
        let cancel = Cancel::new();
        let given_up = CancelOnDrop(cancel.clone());
        let seam = self.workspace.read(cx).busy_readings();
        let read = cx.background_spawn(crate::threading::guarded_read(async move {
            seam.check("pending")?;
            if tracked {
                // (an error hides the strip: "Not pushed" is said only when that was read)
                if git.is_on_upstream_cancellable(&checkout, &read_head, &cancel)? != Some(false) {
                    return anyhow::Ok(None);
                }
            }
            git.read_pending_tip(&checkout, &read_head, local_only, &cancel)
        }));
        self.pending_task = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            drop(given_up);
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if generation != this.pending_generation {
                    return;
                }
                let open = this.session(cx).map(|s| s.location.git_directory.to_string_lossy().into_owned());
                match result {
                    Ok(commit) => {
                        if open.as_deref() == Some(directory.as_str()) {
                            let item = commit
                                .filter(|commit| commit.id == head)
                                .map(|commit| Arc::new(CommitItem::new(commit)));
                            this.set_pending(item, cx);
                        }
                    }
                    Err(error) if sgd_core::is_cancelled(&error) => {}
                    Err(error) if sgd_core::busy(&error).is_some() => this.pending_busy(cx),
                    Err(_) => {
                        this.pending_key = None;
                        this.set_pending(None, cx);
                    }
                }
            })
            .ok();
        }));
    }

    /// Runs the identity and pending-commit reads once the Changes comparison has loaded (at most 1 s later), so they
    /// do not compete with the first diff.
    fn after_first_comparison(&mut self, cx: &mut Context<Self>) {
        let comparison = self.changes.read(cx).comparison().clone();
        self.after_comparison_generation += 1;
        if !comparison.read(cx).is_loading() {
            self.after_comparison = None;
            self.run_after_comparison(cx);
            return;
        }
        let generation = self.after_comparison_generation;
        let (sender, completed) = futures::channel::oneshot::channel::<()>();
        let sender = std::cell::RefCell::new(Some(sender));
        let subscription = cx.subscribe(&comparison, move |_, _, event: &ComparisonEvent, _| {
            if matches!(event, ComparisonEvent::Presented | ComparisonEvent::Failed { .. })
                && let Some(sender) = sender.borrow_mut().take()
            {
                let _ = sender.send(());
            }
        });
        self.after_comparison = Some(cx.spawn(async move |this, cx| {
            let timer = cx.background_executor().timer(Duration::from_secs(1));
            futures::future::select(Box::pin(completed), Box::pin(timer)).await;
            drop(subscription);
            this.update(cx, |this, cx| {
                if generation == this.after_comparison_generation {
                    this.run_after_comparison(cx);
                }
            })
            .ok();
        }));
    }

    fn run_after_comparison(&mut self, cx: &mut Context<Self>) {
        self.read_author(true, cx);
        self.update_pending(cx);
    }

    // ------------------------------------------------------------------ checkout changes

    fn on_workspace_changed(&mut self, cx: &mut Context<Self>) {
        let key = self.session(cx).map(|session| session.location.git_directory.to_string_lossy().into_owned());
        let unchanged = match (&key, &self.draft_key) {
            (None, None) => Some(false),
            (Some(key), Some(current)) if PathKeys::same(Some(key), Some(current)) => Some(true),
            _ => None,
        };
        match unchanged {
            Some(true) => return self.raise_commit_state(cx),
            Some(false) => return,
            None => {}
        }
        // Another checkout: its own draft, identity and strip.
        self.draft_key = key.clone();
        cx.emit(ComposerEvent::DraftKeyChanged);
        let draft = key.as_deref().map(|key| self.drafts.get(key)).unwrap_or_default();
        self.set_message_from_draft(&draft, cx);
        self.pending_check = None;
        self.forget_pending(cx);
        self.recent_commit = None;
        self.git_author = None;
        self.git_author_error = None;
        self.author_for = None;
        self.update_identity(cx);
        cx.notify();
    }
}

/// C#: `ComposerViewModel.Empty`.
/// The notice that the saved messages cannot be read and that what is typed is not saved (also after a panic).
fn not_saved(reason: &str) -> OperationError {
    OperationError::from_text(
        &format!(
            "The saved commit messages could not be read ({reason}). Messages you type are not saved until they can be \
             read again. If the app closes before then, they may be lost: copy anything you want to keep."
        ),
        Some("Reading the saved commit messages"),
    )
}

/// The notice for the copies of commit messages that the last session saved beside the drafts file.
fn recovered_copies(copies: &[std::path::PathBuf]) -> String {
    let names: Vec<String> = copies.iter().map(|path| path.display().to_string()).collect();
    format!(
        "Commit messages typed when the app last closed could not be saved in the usual place. They are in {}. To get \
         a message back, open that file in a text editor and copy it; the file stays until you delete it.",
        names.join(", ")
    )
}

fn empty_author() -> ConfiguredGitAuthor {
    ConfiguredGitAuthor::new(GitIdentity::new("", ""), None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_counts_characters_not_bytes() {
        // C#: StringInfo.ParseCombiningCharacters: text elements, not UTF-16 units.
        let text = "é".repeat(SUMMARY_LIMIT);
        assert_eq!(text.graphemes(true).count(), SUMMARY_LIMIT);
        assert!(text.len() > SUMMARY_LIMIT);
    }
}
