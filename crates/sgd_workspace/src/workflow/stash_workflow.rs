//! Port of `Workflow/StashWorkflow.cs`: the repository's stash list read after an open and after every refresh
//! (stashes belong to the repository, so one made in another worktree or a terminal shows after a refresh, off the
//! first-frame path), the rows (`StashItem`), the page the Changes tab is on (its own lists, the stash list, or one
//! stash) with the open stash, which `StashActions` apply and delete, and the open stash's files and the selected
//! file's comparison.
//!
//! A stash's files are immutable and cached by commit ID (bounded by entries and bytes). Reads are latest-request-wins
//! (a generation and the stored `Task`; a newer request or leaving the stash drops the older one) and run as
//! background operations whose Cancel in the status row shows "Reading the stash's files was cancelled" with Try again.
//!
//! Deviations:
//! - A GPUI entity cannot read the entity that is updating it, so the workflow does not read its owner. It holds the
//!   Changes workflow (to cover and reveal its comparison) and is told by the controller whether the Changes view is
//!   shown (`set_changes_view`). Opening the list from another view emits `StashEvent::ChangesViewRequested`, which the
//!   controller answers with `set_view(Changes)`; the page change emits `PageChanged`, after which the controller's
//!   `active_comparison` is the stash comparison. The submodule list is a later port.
//! - The list read has no operation of its own and no stamp cache yet (Core has no `ReadStashStamp`), as before.
//! - The comparison workflow has no `Tracker` yet (its reads are not operations), as in the other workflows.
//! - A stash whose time Core could not read (`i64::MIN`) shows "unknown date".

use std::rc::Rc;
use std::sync::Arc;

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use gpui::{AppContext as _, Context, Entity, EventEmitter, SharedString, Task};
use sgd_core::{CommitFile, DiffRequest, Git, StashEntry, StashFile};

use super::{ChangesWorkflow, ComparisonWorkflow, FileItem, WorkspaceSession};
use crate::caching::LruCache;
use crate::comparison::ComparisonService;
use crate::formatting::RelativeTimeFormatter;
use crate::operations::{OperationHandle, OperationTracker};
use crate::settings::PathKeys;
use crate::shell::ViewState;
use crate::threading::unless_cancelled;

/// Where the Changes tab is: its own lists, the stash list, or one stash. C#: `StashPage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StashPage {
    #[default]
    None,
    List,
    Detail,
}

/// How the last page change came about (the view decides where keyboard focus goes). C#: `StashNavigation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StashNavigation {
    Open,
    Back,
    Close,
}

/// C#: `ShownChanged`, `ListApplied` and the `Page` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StashEvent {
    /// The open stash changed (the stash commands re-evaluate).
    ShownChanged,
    /// A stash list was applied (open, refresh, after a write).
    ListApplied,
    /// The page changed.
    PageChanged,
    /// A stash's files were applied.
    FilesApplied,
    /// The stash list was opened from another view: the controller switches to the Changes view.
    ChangesViewRequested,
}

/// A stash row: the message (Git's automatic "WIP on …" reads "Work in progress"), then the branch it was made on and
/// its relative time. A stash made on the current branch says so (the row and its caption use the accent).
/// C#: `StashItem`.
#[derive(Debug, PartialEq, Eq)]
pub struct StashItem {
    pub entry: StashEntry,
    /// The message, or "Work in progress" for Git's automatic one.
    pub title: String,
    /// The branch it was made on, or "detached HEAD".
    pub branch_text: String,
    /// Made on the branch the open checkout is on.
    pub is_current_branch: bool,
    /// The absolute local date and time; also the row's accessible help text.
    pub absolute_date: SharedString,
    /// The row's tooltip, three lines: the message, the absolute local date, "On main · stash@{0}".
    pub tooltip: SharedString,
}

impl StashItem {
    pub const WORK_IN_PROGRESS: &'static str = "Work in progress";
    const UNKNOWN_DATE: &'static str = "unknown date";

    pub fn new(entry: StashEntry, current_branch: Option<&str>) -> StashItem {
        let title = if entry.is_work_in_progress || entry.message.trim().is_empty() {
            Self::WORK_IN_PROGRESS.to_string()
        } else {
            entry.message.trim().to_string()
        };
        let branch_text = entry.branch.clone().unwrap_or_else(|| "detached HEAD".to_string());
        let is_current_branch = entry.branch.is_some() && entry.branch.as_deref() == current_branch;
        let absolute_date = match DateTime::from_timestamp(entry.created, 0) {
            Some(created) => RelativeTimeFormatter::absolute(&created),
            None => Self::UNKNOWN_DATE.to_string(),
        };
        // The long date has its own line, like a commit row's: after "On <branch> · " it wrapped inside the tooltip's width.
        let on = match &entry.branch {
            Some(branch) => format!("On {branch}"),
            None => "On a detached HEAD".to_string(),
        };
        let tooltip = format!("{title}\n{absolute_date}\n{on} · {}", entry.name());
        StashItem {
            entry,
            title,
            branch_text,
            is_current_branch,
            absolute_date: absolute_date.into(),
            tooltip: tooltip.into(),
        }
    }

    /// `stash@{n}`.
    pub fn name(&self) -> String {
        self.entry.name()
    }

    /// "2 hours ago". Counted when it is shown: a row stays on the screen for hours.
    pub fn age(&self, now: DateTime<Utc>) -> String {
        match DateTime::from_timestamp(self.entry.created, 0) {
            Some(created) => RelativeTimeFormatter::relative_at(&created, &now),
            None => Self::UNKNOWN_DATE.to_string(),
        }
    }

    /// What a screen reader says for the row: "Fix the login form, main, this branch, 2 hours ago".
    pub fn accessible_name(&self, now: DateTime<Utc>) -> String {
        format!(
            "{}, {}{}, {}",
            self.title,
            self.branch_text,
            if self.is_current_branch { ", this branch" } else { "" },
            self.age(now)
        )
    }

    /// The same stash at the same position, shown the same way (a refresh keeps the row object).
    fn same_as(&self, entry: &StashEntry, current_branch: Option<&str>) -> bool {
        self.entry.id == entry.id
            && self.entry.index == entry.index
            && self.entry.subject == entry.subject
            && self.is_current_branch == (entry.branch.is_some() && entry.branch.as_deref() == current_branch)
    }
}

type FilesKey = (PathBuf, String);

/// C#: `StashWorkflow`.
pub struct StashWorkflow {
    operations: Entity<OperationTracker>,
    changes: Entity<ChangesWorkflow>,
    comparison: Entity<ComparisonWorkflow>,
    files_state: Entity<ViewState>,
    changes_view: bool,
    file_cache: LruCache<FilesKey, Arc<Vec<StashFile>>>,
    files: Arc<Vec<Arc<FileItem>>>,
    stash_files: Arc<Vec<StashFile>>,
    selected_file: Option<Arc<FileItem>>,
    is_loading_files: bool,
    files_generation: u64,
    files_task: Option<Task<()>>,
    files_operation: Option<OperationHandle>,
    items: Vec<Arc<StashItem>>,
    items_repository: Option<String>,
    session: Option<Rc<WorkspaceSession>>,
    read_task: Option<Task<()>>,
    reading: bool,
    page: StashPage,
    last_navigation: Option<StashNavigation>,
    list_selection: Option<Arc<StashItem>>,
    shown: Option<Arc<StashItem>>,
}

impl EventEmitter<StashEvent> for StashWorkflow {}

impl StashWorkflow {
    pub const FILE_LIST_CACHE_ENTRIES: usize = 32;
    pub const FILE_LIST_CACHE_BYTES: i64 = 8 * 1024 * 1024;
    pub const LIST_PLACEHOLDER: &'static str = "Open a stash to see its changes";
    pub const FILE_PLACEHOLDER: &'static str = "Select a file from this stash";
    /// What the tooltip of a submodule's row adds when `git stash show` has no such row.
    pub const HIDDEN_TOOLTIP: &'static str = "Git leaves this submodule out of its own lists, because a setting says to ignore it (ignore = all, or diff.ignoreSubmodules). The change is in the stash all the same.";

    pub fn new(
        operations: Entity<OperationTracker>,
        changes: Entity<ChangesWorkflow>,
        service: Arc<ComparisonService>,
        cx: &mut Context<Self>,
    ) -> Self {
        let comparison = cx.new(|cx| ComparisonWorkflow::new(service, Self::LIST_PLACEHOLDER, cx));
        let files_state = cx.new(|_| ViewState::new());
        StashWorkflow {
            operations,
            changes,
            comparison,
            files_state,
            changes_view: true,
            file_cache: LruCache::with_limits(
                Self::FILE_LIST_CACHE_ENTRIES,
                Self::FILE_LIST_CACHE_BYTES,
                |files: &Arc<Vec<StashFile>>| {
                    64 + files.iter().map(|file| 160 + 2 * file.path.len() as i64).sum::<i64>()
                },
            ),
            files: Arc::default(),
            stash_files: Arc::default(),
            selected_file: None,
            is_loading_files: false,
            files_generation: 0,
            files_task: None,
            files_operation: None,
            items: Vec::new(),
            items_repository: None,
            session: None,
            read_task: None,
            reading: false,
            page: StashPage::None,
            last_navigation: None,
            list_selection: None,
            shown: None,
        }
    }

    /// The selected stash file's comparison (read-only, like a commit's file in History).
    pub fn comparison(&self) -> &Entity<ComparisonWorkflow> {
        &self.comparison
    }

    /// Loading, empty and error message for a stash's files.
    pub fn files_state(&self) -> &Entity<ViewState> {
        &self.files_state
    }

    /// The controller tells which view is shown (the Changes comparison is revealed when the pane closes there).
    pub fn set_changes_view(&mut self, shown: bool) {
        self.changes_view = shown;
    }

    /// Newest first, as Git lists them.
    pub fn items(&self) -> &[Arc<StashItem>] {
        &self.items
    }

    /// The raw entries behind `items`.
    pub fn entries(&self) -> Vec<StashEntry> {
        self.items.iter().map(|item| item.entry.clone()).collect()
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    pub fn has_stashes(&self) -> bool {
        !self.items.is_empty()
    }

    /// A read is in flight.
    pub fn is_reading(&self) -> bool {
        self.reading
    }

    /// Stashes made on the branch the checkout is on now: the reminder after switching back.
    pub fn from_current_branch(&self) -> usize {
        self.items.iter().filter(|item| item.is_current_branch).count()
    }

    /// "1 from this branch" (accent, before the row's chevron), or empty.
    pub fn row_caption(&self) -> String {
        match self.from_current_branch() {
            0 => String::new(),
            count => format!("{} from this branch", crate::workflow::group(count)),
        }
    }

    pub fn has_row_caption(&self) -> bool {
        self.from_current_branch() > 0
    }

    /// "Stashes, 2, 1 from this branch".
    pub fn row_accessible_name(&self) -> String {
        let count = crate::workflow::group(self.count());
        if self.has_row_caption() {
            format!("Stashes, {count}, {}", self.row_caption())
        } else {
            format!("Stashes, {count}")
        }
    }

    pub fn row_tooltip(&self) -> String {
        if self.count() == 1 {
            "Show the stash of this repository".to_string()
        } else {
            format!("Show the {} stashes of this repository", crate::workflow::group(self.count()))
        }
    }

    // ------------------------------------------------------------------ navigation

    pub fn page(&self) -> StashPage {
        self.page
    }

    /// The stash list or a stash is shown instead of the Changes lists.
    pub fn is_open(&self) -> bool {
        self.page != StashPage::None
    }

    pub fn is_list_shown(&self) -> bool {
        self.page == StashPage::List
    }

    pub fn is_detail_shown(&self) -> bool {
        self.page == StashPage::Detail
    }

    pub fn last_navigation(&self) -> Option<StashNavigation> {
        self.last_navigation
    }

    /// The highlighted row of the list (kept while a stash is open, so Back returns to it).
    pub fn list_selection(&self) -> Option<&Arc<StashItem>> {
        self.list_selection.as_ref()
    }

    pub fn set_list_selection(&mut self, item: Option<Arc<StashItem>>, cx: &mut Context<Self>) {
        self.list_selection = item;
        cx.notify();
    }

    /// The open stash (the detail page).
    pub fn shown(&self) -> Option<&Arc<StashItem>> {
        self.shown.as_ref()
    }

    fn set_shown(&mut self, shown: Option<Arc<StashItem>>, cx: &mut Context<Self>) {
        let changed = match (&self.shown, &shown) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        if changed {
            self.shown = shown;
            cx.emit(StashEvent::ShownChanged);
            cx.notify();
        }
    }

    /// Shows the stash list (the row under the Changes lists), in the Changes view. Not in a bare repository.
    pub fn open_list(&mut self, cx: &mut Context<Self>) {
        if !self.has_stashes() || self.session.as_ref().is_none_or(|session| session.location.is_bare) {
            return;
        }
        if !self.changes_view {
            cx.emit(StashEvent::ChangesViewRequested);
        }
        let keep = self.list_selection.as_ref().filter(|selected| self.items.iter().any(|i| Arc::ptr_eq(i, selected)));
        self.list_selection = keep.or(self.items.first()).cloned();
        self.navigate(StashPage::List, StashNavigation::Open, cx);
    }

    /// Opens one stash: its files, the first one selected and compared.
    pub fn open_stash(&mut self, item: &Arc<StashItem>, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        if !self.items.iter().any(|known| Arc::ptr_eq(known, item)) {
            return;
        }
        self.list_selection = Some(item.clone());
        if self.shown.as_ref().is_none_or(|shown| !Arc::ptr_eq(shown, item)) || self.page != StashPage::Detail {
            self.set_shown(Some(item.clone()), cx);
            self.files = Arc::default();
            self.stash_files = Arc::default();
            self.selected_file = None;
            self.load_files(session, item.clone(), cx);
        }
        self.navigate(StashPage::Detail, StashNavigation::Open, cx);
    }

    /// Esc, Backspace, Alt+Left or the back button: from a stash to the list, from the list to Changes.
    pub fn back(&mut self, cx: &mut Context<Self>) {
        match self.page {
            StashPage::Detail => {
                self.leave_detail(cx);
                self.navigate(StashPage::List, StashNavigation::Back, cx);
            }
            StashPage::List => self.navigate(StashPage::None, StashNavigation::Back, cx),
            StashPage::None => {}
        }
    }

    /// Back to the Changes lists (after Apply, or when the list became empty).
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.page == StashPage::None {
            return;
        }
        self.leave_detail(cx);
        self.navigate(StashPage::None, StashNavigation::Close, cx);
    }

    fn leave_detail(&mut self, cx: &mut Context<Self>) {
        self.files_generation += 1;
        self.files_task = None;
        self.end_files_operation(false, cx);
        self.is_loading_files = false;
        self.set_shown(None, cx);
        self.files = Arc::default();
        self.stash_files = Arc::default();
        self.selected_file = None;
        self.files_state.update(cx, |state, cx| state.show_content(cx));
    }

    fn navigate(&mut self, page: StashPage, how: StashNavigation, cx: &mut Context<Self>) {
        self.last_navigation = Some(how);
        if page != StashPage::Detail {
            self.comparison.update(cx, |comparison, cx| comparison.clear(Self::LIST_PLACEHOLDER, cx));
        }
        let covering = page != StashPage::None;
        self.changes.update(cx, |changes, _| changes.set_covered(covering));
        if self.page != page {
            self.page = page;
            cx.emit(StashEvent::PageChanged);
        }
        cx.notify();
        // The Changes comparison was left alone while the stash pane covered it: show it current again.
        if !covering && self.changes_view {
            self.changes.update(cx, |changes, cx| changes.reveal(cx));
        }
    }

    /// The Changes view became visible again with the stash pane open: revalidates the shown comparison.
    pub fn reveal(&mut self, cx: &mut Context<Self>) {
        if let Some(file) = self.selected_file.clone() {
            self.show_file(&file, cx);
        }
    }

    // ------------------------------------------------------------------ one stash: files and comparison

    pub fn files(&self) -> &[Arc<FileItem>] {
        &self.files
    }

    pub fn selected_file(&self) -> Option<&Arc<FileItem>> {
        self.selected_file.as_ref()
    }

    pub fn is_loading_files(&self) -> bool {
        self.is_loading_files
    }

    /// "3 changed files", and "1 submodule hidden by Git" for the submodules that Git's own list of the stash leaves out.
    pub fn files_summary(&self) -> String {
        let summary = match self.files.len() {
            1 => "1 changed file".to_string(),
            count => format!("{} changed files", crate::workflow::group(count)),
        };
        match self.stash_files.iter().filter(|file| file.hidden_by_git).count() {
            0 => summary,
            1 => format!("{summary} · 1 submodule hidden by Git"),
            hidden => format!("{summary} · {} submodules hidden by Git", crate::workflow::group(hidden)),
        }
    }

    /// The Core file behind a row of `files` (tracked change or untracked file).
    pub fn file_of(&self, item: &Arc<FileItem>) -> Option<&StashFile> {
        self.files.iter().position(|file| Arc::ptr_eq(file, item)).and_then(|index| self.stash_files.get(index))
    }

    pub fn select_file(&mut self, file: Option<Arc<FileItem>>, cx: &mut Context<Self>) {
        self.selected_file = file.clone();
        cx.notify();
        match file {
            None => self.comparison.update(cx, |comparison, cx| comparison.clear(Self::FILE_PLACEHOLDER, cx)),
            Some(file) => self.show_file(&file, cx),
        }
    }

    pub fn request_for(&self, file: &Arc<FileItem>) -> Option<DiffRequest> {
        let session = self.session.as_ref()?;
        let stash = self.shown.as_ref()?;
        let stash_file = self.file_of(file)?;
        Some(Git::stash_diff_request(&session.location, &stash.entry, stash_file))
    }

    fn show_file(&mut self, file: &Arc<FileItem>, cx: &mut Context<Self>) {
        let (Some(session), Some(request)) = (self.session.clone(), self.request_for(file)) else { return };
        let head = session.status.head.clone();
        self.comparison.update(cx, |comparison, cx| {
            comparison.show(session.git.clone(), session.location.clone(), request, head, None, cx)
        });
    }

    fn load_files(&mut self, session: Rc<WorkspaceSession>, item: Arc<StashItem>, cx: &mut Context<Self>) {
        let key: FilesKey = (session.location.common_directory.clone(), item.entry.id.clone());
        if let Some(cached) = self.file_cache.try_get(&key) {
            self.files_generation += 1;
            self.files_task = None;
            self.end_files_operation(false, cx);
            self.apply_files(cached, cx);
            return;
        }
        self.files_generation += 1;
        let generation = self.files_generation;
        self.is_loading_files = true;
        cx.notify();
        self.files_state.update(cx, |state, cx| state.show_loading("Reading the stash's files…", cx));
        self.comparison.update(cx, |comparison, cx| comparison.clear(Self::FILE_PLACEHOLDER, cx));
        self.end_files_operation(false, cx);
        let operation = self
            .operations
            .update(cx, |tracker, cx| {
                tracker.start(
                    "Reading the files in this stash…",
                    crate::operations::OperationOptions::BACKGROUND_READ,
                    cx,
                )
            })
            .ok();
        let cancel = operation.as_ref().map(|operation| operation.cancel().clone());
        self.files_operation = operation;
        let (git, location, entry) = (session.git.clone(), session.location.clone(), item.entry.clone());
        self.files_task = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_spawn(crate::threading::guarded_read(async move {
                git.stash_changes(&location, &entry).map(Arc::new)
            }));
            let outcome = unless_cancelled(read, cancel).await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if generation != this.files_generation {
                    return;
                }
                match outcome {
                    None => this.files_cancelled(cx),
                    Some(Err(error)) => this.files_failed(&error, cx),
                    Some(Ok(files)) => {
                        // (whether Git hides a submodule can change under the same stash)
                        if !files.iter().any(|file| file.is_submodule) {
                            this.file_cache.set(key, files.clone());
                        }
                        if this.shown.as_ref().is_some_and(|shown| shown.entry.id == item.entry.id) {
                            this.apply_files(files, cx);
                        }
                    }
                }
            })
            .ok();
        }));
    }

    fn retry_files_handler(&self, cx: &mut Context<Self>) -> crate::Handler {
        let this = cx.entity().downgrade();
        Rc::new(move |_, cx| {
            this.update(cx, |this, cx| {
                if let (Some(session), Some(item)) = (this.session.clone(), this.shown.clone()) {
                    this.load_files(session, item, cx);
                }
            })
            .ok();
        })
    }

    fn files_cancelled(&mut self, cx: &mut Context<Self>) {
        self.files_task = None;
        self.is_loading_files = false;
        let again = self.retry_files_handler(cx);
        self.files_state.update(cx, |state, cx| {
            state.show_empty("Reading the stash's files was cancelled", Some("Try again".into()), Some(again), cx)
        });
        self.end_files_operation(true, cx);
        cx.notify();
    }

    fn files_failed(&mut self, error: &anyhow::Error, cx: &mut Context<Self>) {
        self.files_task = None;
        self.is_loading_files = false;
        let again = self.retry_files_handler(cx);
        let reason = crate::operations::OperationError::from_error(error, None).summary;
        let message = format!("Unable to read the stash's files. {reason}");
        self.files_state.update(cx, |state, cx| state.show_error(message, Some("Try again".into()), Some(again), cx));
        if let Some(operation) = self.files_operation.take() {
            self.operations.update(cx, |tracker, cx| tracker.fail_with(operation.id(), error, cx));
        }
        cx.notify();
    }

    fn apply_files(&mut self, files: Arc<Vec<StashFile>>, cx: &mut Context<Self>) {
        self.is_loading_files = false;
        self.end_files_operation(false, cx);
        let items: Vec<Arc<FileItem>> = files
            .iter()
            .map(|file| {
                let mut item = FileItem::from_commit_file(&CommitFile {
                    path: file.path.clone(),
                    old_path: file.old_path.clone(),
                    code: file.code,
                });
                if file.hidden_by_git {
                    item.tooltip = format!("{}\n{}", item.tooltip, Self::HIDDEN_TOOLTIP).into();
                }
                Arc::new(item)
            })
            .collect();
        let empty = items.is_empty();
        self.files = Arc::new(items);
        self.stash_files = files;
        cx.notify();
        if empty {
            self.files_state.update(cx, |state, cx| state.show_empty("This stash has no file changes", None, None, cx));
            self.comparison.update(cx, |comparison, cx| comparison.clear("This stash has no file changes", cx));
        } else {
            self.files_state.update(cx, |state, cx| state.show_content(cx));
        }
        cx.emit(StashEvent::FilesApplied);
        if let Some(first) = self.files.first().cloned() {
            self.select_file(Some(first), cx);
        }
    }

    fn end_files_operation(&mut self, cancelled: bool, cx: &mut Context<Self>) {
        if let Some(operation) = self.files_operation.take() {
            self.operations.update(cx, |tracker, cx| {
                if cancelled {
                    tracker.cancelled(operation.id(), cx);
                } else {
                    tracker.complete(operation.id(), None, Vec::new(), cx);
                }
            });
        }
    }

    // ------------------------------------------------------------------ reading the list

    /// A checkout opened: back to its Changes lists; another repository's rows go at once (the list is read next).
    pub fn opened(&mut self, session: Option<Rc<WorkspaceSession>>, cx: &mut Context<Self>) {
        self.session = session;
        self.read_task = None;
        self.reading = false;
        self.close(cx);
        let same_repository = self.session.as_ref().is_some_and(|session| {
            PathKeys::same(self.items_repository.as_deref(), Some(&session.location.common_directory.to_string_lossy()))
        });
        if !same_repository && (!self.items.is_empty() || self.items_repository.is_some()) {
            self.list_selection = None;
            self.items.clear();
            self.items_repository = None;
            cx.notify();
        }
    }

    /// Reads the stash list of `session` in the background (latest wins).
    pub fn read(&mut self, session: Rc<WorkspaceSession>, cx: &mut Context<Self>) {
        let (git, location) = (session.git.clone(), session.location.clone());
        let repository = location.common_directory.to_string_lossy().into_owned();
        self.session = Some(session);
        self.reading = true;
        self.read_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(crate::threading::guarded_read(async move {
                    if location.is_bare { Ok(Vec::new()) } else { git.stashes(&location) }
                }))
                .await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                this.reading = false;
                match result {
                    Ok(entries) => {
                        let Some(session) = this.session.clone() else { return };
                        if !PathKeys::same(
                            Some(&repository),
                            Some(&session.location.common_directory.to_string_lossy()),
                        ) {
                            return;
                        }
                        this.items_repository = Some(repository);
                        this.apply(entries, &session, cx);
                    }
                    // The previous list stays; the next refresh asks again. A background read does not raise an error,
                    // except a panic: that is a fault of the app, and an empty list at open would say "no stashes".
                    Err(error) => {
                        if let Some(internal) = error.downcast_ref::<crate::threading::InternalError>() {
                            this.operations.update(cx, |tracker, cx| {
                                tracker.report_error(internal.operation_error(Some("Reading the stashes")), cx)
                            });
                        } else {
                            log::warn!("reading the stashes failed: {error:#}");
                        }
                    }
                }
            })
            .ok();
        }));
    }

    fn apply(&mut self, entries: Vec<StashEntry>, session: &WorkspaceSession, cx: &mut Context<Self>) {
        let branch = session.status.branch.as_deref();
        let items: Vec<Arc<StashItem>> = entries
            .into_iter()
            .map(|entry| match self.items.iter().find(|item| item.entry.id == entry.id) {
                Some(existing) if existing.same_as(&entry, branch) => existing.clone(),
                _ => Arc::new(StashItem::new(entry, branch)),
            })
            .collect();
        // Taken first: the highlighted row follows its commit, wherever it moved in the list.
        let highlighted = self.list_selection.as_ref().map(|item| item.entry.id.clone());
        let unchanged =
            items.len() == self.items.len() && items.iter().zip(&self.items).all(|(a, b)| Arc::ptr_eq(a, b));
        if !unchanged {
            self.items = items;
            cx.notify();
        }
        if let Some(id) = highlighted {
            self.list_selection = self.items.iter().find(|item| item.entry.id == id).or(self.items.first()).cloned();
        }
        // The open stash follows its commit, wherever it moved in the list.
        if let Some(shown) = self.shown.clone() {
            match self.items.iter().find(|item| item.entry.id == shown.entry.id).cloned() {
                Some(same) => self.set_shown(Some(same), cx),
                None if self.page == StashPage::Detail => {
                    // Dropped elsewhere (a terminal, another window): back to the list.
                    self.leave_detail(cx);
                    self.navigate(StashPage::List, StashNavigation::Back, cx);
                }
                None => {}
            }
        }
        if self.page != StashPage::None && self.items.is_empty() {
            self.close(cx);
        }
        cx.emit(StashEvent::ListApplied);
    }
}
