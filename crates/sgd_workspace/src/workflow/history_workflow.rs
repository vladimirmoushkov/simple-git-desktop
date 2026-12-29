//! Port of `Workflow/HistoryWorkflow.cs` (the checked-out branch's history: pages, search, selection, eligibility,
//! unpushed marks, the selected commit's files and their comparison).
//!
//! Reads run in the background; each kind keeps its `Task` and a generation, so a newer request drops the older one
//! (C#: `LatestRequest`). Pages, file lists and counts are cached (bounded by entries and bytes). Leaving History drops
//! unfinished reads (a search resumes on return); completed results stay, so entering again draws them at once.
//!
//! Deviations: the workflow holds the session the controller hands it (`set_session`) instead of reading its owner
//! (a GPUI entity cannot read the entity that is updating it). Pages are read whole (`Git::history_page` and
//! `Git::history_search_page`), so there are no partial rows ("3 matches so far"). `HistoryWorkflow.Branches.cs`
//! (another branch's history, missing marks, pending selections, cherry-pick eligibility) is the `branches` module
//! below this one; commit messages (`ReadMessagesAsync`) are `read_messages`. The prewarm of the next file's
//! comparison is a later port.

mod branches;
mod revisions;
mod shown_commit;

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{AppContext as _, Context, Entity, EventEmitter, SharedString, Task};
use sgd_core::{
    Cancel, CancelOnDrop, Commit, CommitFile, DiffKind, DiffRequest, FileHistoryFrom, FileHistoryPlace,
    FileHistoryRequest, WriteKind,
};

use super::change_selection::group;
use super::history_rules::offered;
use super::workspace_controller::{BUSY_IN_SHORT, BusyReadings};
use super::{CommitItem, ComparisonWorkflow, Eligibility, FileItem, HistoryRules, SquashPlan, WorkspaceSession};
use crate::caching::LruCache;
use crate::comparison::ComparisonService;
use crate::operations::{OperationEvent, OperationHandle, OperationOptions, OperationTracker};
use crate::shell::ViewState;
use crate::threading::unless_cancelled;

/// Core's History page size (C#: `GitRepository.HistoryPageSize`; never a local constant in the views).
pub const PAGE_SIZE: usize = 200;

/// One page of History as shown (C#: `HistoryPage`).
#[derive(Debug)]
pub struct HistoryPage {
    pub tip: String,
    pub query: Option<String>,
    /// The file whose commits alone are listed.
    pub only: Option<String>,
    pub number: usize,
    pub commits: Arc<Vec<Arc<CommitItem>>>,
    pub has_next: bool,
    /// Where the next page of a file's history begins.
    pub next: Option<FileHistoryPlace>,
    /// The commit the list starts from has the file.
    pub has_file: bool,
}

/// Whose history "History of this file" lists.
#[derive(Debug, Clone, Copy)]
pub enum FileHistoryOf<'a> {
    /// The branch that History shows.
    Shown,
    /// The checkout's own, for a file of its changes.
    Checkout,
    /// A side of "Compare branches".
    Branch(&'a HistoryBranch),
}

/// What the whole history showed before one file's took its place.
struct Whole {
    tip: String,
    query: Option<String>,
    number: usize,
    selected: HashSet<String>,
    shown: Option<ShownFile>,
}

/// A commit with the parent and the file that were chosen in it.
struct ShownFile {
    commit: String,
    parent: Option<String>,
    file: Option<String>,
}

/// C#: `HistoryPageKey`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HistoryPageKey {
    pub repository: PathBuf,
    pub tip: String,
    pub query: Option<String>,
    pub only: Option<String>,
    pub number: usize,
}

/// A parent of a merge commit, for the parent picker (C#: `ParentChoice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentChoice {
    pub id: String,
    pub number: usize,
    pub label: String,
}

/// C#: the workflow's events (`CommitsApplied`, `SearchResultsApplied`, `FilesApplied`, `UnpushedApplied`,
/// `PagingChanged`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryEvent {
    /// The first rows of a full-history page were applied.
    CommitsApplied,
    /// The first rows of a search were applied.
    SearchResultsApplied,
    /// The selected commit's files were applied.
    FilesApplied,
    /// The exact unpushed marks were applied to the rows.
    UnpushedApplied,
    /// The newer/older commands may have changed state.
    PagingChanged,
    /// The missing marks of the shown branch were applied to the rows (C#: `MissingApplied`).
    MissingApplied,
    /// The branch list was read (C#: `BranchesApplied`).
    BranchesApplied,
    /// Commits were asked for from elsewhere in the window (one of them, or those of one file): the list takes the
    /// keyboard.
    CommitsAsked,
    /// A reading found the repository busy and kept what it showed.
    ReadBusy,
}

pub use branches::HistoryBranch;
pub(crate) use branches::branch_list;

/// The running read of commit messages (C#: `_revisionRead` and its operation).
struct RevisionRead {
    cancel: Cancel,
    operation: Option<OperationHandle>,
    _task: Task<()>,
}

type FileListKey = (PathBuf, String, Option<String>);

/// C#: `HistoryWorkflow`.
pub struct HistoryWorkflow {
    /// For tests: which readings find the repository busy.
    busy_readings: BusyReadings,
    session: Option<Rc<WorkspaceSession>>,
    operations: Entity<OperationTracker>,
    comparison: Entity<ComparisonWorkflow>,
    commits_state: Entity<ViewState>,
    files_state: Entity<ViewState>,
    pages: LruCache<HistoryPageKey, Arc<HistoryPage>>,
    counts: LruCache<(PathBuf, String), u64>,
    files: LruCache<FileListKey, Arc<Vec<Arc<FileItem>>>>,
    page_size: Option<usize>,
    page_number: usize,
    page: Option<Arc<HistoryPage>>,
    reading: Option<HistoryPageKey>,
    commits: Arc<Vec<Arc<CommitItem>>>,
    selected_commit: Option<Arc<CommitItem>>,
    selected_commits: Vec<Arc<CommitItem>>,
    file_items: Arc<Vec<Arc<FileItem>>>,
    visible_files: Arc<Vec<Arc<FileItem>>>,
    selected_file: Option<Arc<FileItem>>,
    parents: Vec<ParentChoice>,
    selected_parent: Option<ParentChoice>,
    is_loading_commits: bool,
    is_loading_files: bool,
    is_searching: bool,
    search_cancelled: bool,
    resume_on_enter: bool,
    search_text: String,
    active_query: Option<String>,
    /// "Only src/a.rs": the list holds the commits of this file alone.
    only: Option<String>,
    /// Where "Show all commits" goes back to.
    whole: Option<Whole>,
    /// The commits (IDs) to select in the page that comes next: the first of these sets that it has a commit of.
    preferred: Vec<HashSet<String>>,
    /// The file to select when the files of its commit are read next.
    back_to: Option<ShownFile>,
    summary: SharedString,
    summary_tooltip: SharedString,
    files_summary: SharedString,
    file_filter: String,
    commits_operation: Option<OperationHandle>,
    files_operation: Option<OperationHandle>,
    undo: Eligibility,
    squash: Eligibility,
    squash_plan: Option<SquashPlan>,
    /// History of another branch (`HistoryWorkflow.Branches.cs`).
    branches: branches::BranchState,
    /// The commit that "Show in History" is after, until its row is there; then its file, until the files are.
    wanted: Option<shown_commit::Wanted>,
    wanted_file: Option<(String, String)>,
    /// A revision read (commit messages) is running; it blocks undo and squash like R32's `_revisionRead`.
    is_reading_revisions: bool,
    revision: Option<RevisionRead>,
    revision_generation: u64,
    /// Exact unpushed ids (Core: `rev-list @{upstream}..HEAD`) for one session object; every refresh makes a new
    /// session, so a refresh asks again (Core answers from its stamp cache when unchanged).
    unpushed: Option<(Rc<WorkspaceSession>, HashSet<String>)>,
    unpushed_requested: Option<Rc<WorkspaceSession>>,
    commits_generation: u64,
    files_generation: u64,
    commits_task: Option<Task<()>>,
    files_task: Option<Task<()>>,
    count_task: Option<Task<()>>,
    unpushed_task: Option<Task<()>>,
    _subscriptions: Vec<gpui::Subscription>,
}

impl EventEmitter<HistoryEvent> for HistoryWorkflow {}

const FILES_PLACEHOLDER: &str = "Select a file from this commit";
// A setting can hide a submodule that the commit moves: the words do not say that nothing changed.
pub(super) const NOTHING_IN_COMMIT: &str = "No changes to show in this commit";
pub(super) const NO_FILES_IN_COMMIT: &str = "No files to show";
const NOT_OPEN: &str = "Open a repository first";

impl HistoryWorkflow {
    pub const PAGE_CACHE_ENTRIES: usize = 32;
    pub const FILE_LIST_CACHE_ENTRIES: usize = 64;
    pub const COUNT_CACHE_ENTRIES: usize = 16;
    pub const PAGE_CACHE_BYTES: i64 = 24 * 1024 * 1024;
    pub const FILE_LIST_CACHE_BYTES: i64 = 48 * 1024 * 1024;

    pub(crate) fn new(
        operations: Entity<OperationTracker>,
        service: Arc<ComparisonService>,
        busy_readings: BusyReadings,
        cx: &mut Context<Self>,
    ) -> Self {
        let comparison = cx.new(|cx| ComparisonWorkflow::new(service, "", cx));
        let commits_state = cx.new(|_| ViewState::new());
        let files_state = cx.new(|_| ViewState::new());
        let subscriptions =
            vec![cx.subscribe(&operations, |this, _, _: &OperationEvent, cx| this.refresh_eligibility(cx))];
        HistoryWorkflow {
            busy_readings,
            session: None,
            operations,
            comparison,
            commits_state,
            files_state,
            pages: LruCache::with_limits(Self::PAGE_CACHE_ENTRIES, Self::PAGE_CACHE_BYTES, estimate_page),
            counts: LruCache::new(Self::COUNT_CACHE_ENTRIES),
            files: LruCache::with_limits(Self::FILE_LIST_CACHE_ENTRIES, Self::FILE_LIST_CACHE_BYTES, estimate_files),
            page_size: Some(PAGE_SIZE),
            page_number: 0,
            page: None,
            reading: None,
            commits: Arc::default(),
            selected_commit: None,
            selected_commits: Vec::new(),
            file_items: Arc::default(),
            visible_files: Arc::default(),
            selected_file: None,
            parents: Vec::new(),
            selected_parent: None,
            is_loading_commits: false,
            is_loading_files: false,
            is_searching: false,
            search_cancelled: false,
            resume_on_enter: false,
            search_text: String::new(),
            active_query: None,
            only: None,
            whole: None,
            preferred: Vec::new(),
            back_to: None,
            summary: "Commits at the selected checkout".into(),
            summary_tooltip: "Commits at the selected checkout".into(),
            files_summary: SharedString::default(),
            file_filter: String::new(),
            commits_operation: None,
            files_operation: None,
            undo: Eligibility::no("Select the latest commit to undo it"),
            squash: Eligibility::no("Select two or more consecutive commits to squash them"),
            squash_plan: None,
            branches: branches::BranchState::new(),
            wanted: None,
            wanted_file: None,
            is_reading_revisions: false,
            revision: None,
            revision_generation: 0,
            unpushed: None,
            unpushed_requested: None,
            commits_generation: 0,
            files_generation: 0,
            commits_task: None,
            files_task: None,
            count_task: None,
            unpushed_task: None,
            _subscriptions: subscriptions,
        }
    }

    // ------------------------------------------------------------------ state for the views

    pub fn comparison(&self) -> &Entity<ComparisonWorkflow> {
        &self.comparison
    }

    /// Loading, empty and error message for the commit list.
    pub fn commits_state(&self) -> &Entity<ViewState> {
        &self.commits_state
    }

    /// Loading, empty and error message for the changed-files list.
    pub fn files_state(&self) -> &Entity<ViewState> {
        &self.files_state
    }

    pub fn commits(&self) -> &Arc<Vec<Arc<CommitItem>>> {
        &self.commits
    }

    pub fn page(&self) -> Option<&Arc<HistoryPage>> {
        self.page.as_ref()
    }

    pub fn page_number(&self) -> usize {
        self.page_number
    }

    pub fn page_size(&self) -> Option<usize> {
        self.page_size
    }

    pub fn is_loading_commits(&self) -> bool {
        self.is_loading_commits
    }

    pub fn is_searching(&self) -> bool {
        self.is_searching
    }

    pub fn summary(&self) -> &SharedString {
        &self.summary
    }

    pub fn summary_tooltip(&self) -> &SharedString {
        &self.summary_tooltip
    }

    pub fn can_go_newer(&self) -> bool {
        self.page_number > 0 && !self.is_loading_commits && self.page.is_some()
    }

    pub fn can_go_older(&self) -> bool {
        self.page.as_ref().is_some_and(|page| page.has_next) && !self.is_loading_commits
    }

    pub fn search_text(&self) -> &str {
        &self.search_text
    }

    /// The query whose results are shown (None: the full history).
    pub fn active_query(&self) -> Option<&str> {
        self.active_query.as_deref()
    }

    pub fn is_search_active(&self) -> bool {
        self.active_query.is_some()
    }

    pub fn has_search_text(&self) -> bool {
        !self.search_text.is_empty()
    }

    /// The commit whose files are shown (the focused row of the selection).
    pub fn selected_commit(&self) -> Option<&Arc<CommitItem>> {
        self.selected_commit.as_ref()
    }

    /// Every selected commit, in selection order.
    pub fn selected_commits(&self) -> &[Arc<CommitItem>] {
        &self.selected_commits
    }

    pub fn selection_count(&self) -> usize {
        self.selected_commits.len()
    }

    /// The selected commits in history order (inconsistency 22).
    pub fn selected_in_list_order(&self) -> Vec<Arc<CommitItem>> {
        HistoryRules::in_list_order(&self.selected_commits, &self.commits, |item| item.commit.id.clone())
    }

    pub fn undo(&self) -> &Eligibility {
        &self.undo
    }

    pub fn squash(&self) -> &Eligibility {
        &self.squash
    }

    pub fn squash_plan(&self) -> Option<&SquashPlan> {
        self.squash_plan.as_ref()
    }

    /// The selection bar appears for two or more selected commits; its button explains ineligibility.
    pub fn show_squash_bar(&self) -> bool {
        self.selected_commits.len() >= 2
    }

    pub fn squash_label(&self) -> String {
        match &self.squash_plan {
            Some(plan) => format!("Squash {} commits…", plan.oldest_first.len()),
            None => format!("Squash {} commits…", self.selected_commits.len()),
        }
    }

    pub fn selection_text(&self) -> String {
        format!("{} commits selected", group(self.selected_commits.len()))
    }

    pub fn files(&self) -> &Arc<Vec<Arc<FileItem>>> {
        &self.file_items
    }

    /// The changed files shown (filtered).
    pub fn visible_files(&self) -> &Arc<Vec<Arc<FileItem>>> {
        &self.visible_files
    }

    pub fn selected_file(&self) -> Option<&Arc<FileItem>> {
        self.selected_file.as_ref()
    }

    pub fn is_loading_files(&self) -> bool {
        self.is_loading_files
    }

    pub fn files_summary(&self) -> &SharedString {
        &self.files_summary
    }

    pub fn can_filter_files(&self) -> bool {
        !self.file_items.is_empty()
    }

    pub fn file_filter(&self) -> &str {
        &self.file_filter
    }

    /// Parents of a merge commit (first parent by default); empty for ordinary and root commits.
    pub fn parent_choices(&self) -> &[ParentChoice] {
        &self.parents
    }

    pub fn is_merge(&self) -> bool {
        self.parents.len() > 1
    }

    pub fn selected_parent(&self) -> Option<&ParentChoice> {
        self.selected_parent.as_ref()
    }

    /// A revision read (commit messages) is running: undo and squash wait for it.
    pub fn is_reading_revisions(&self) -> bool {
        self.is_reading_revisions
    }

    /// No read of History is in flight (the comparison's own reads are not counted).
    pub fn is_idle(&self) -> bool {
        !self.is_loading_commits && !self.is_loading_files
    }

    /// The session the controller opened or refreshed (C# reads `_owner.Session`).
    pub fn set_session(&mut self, session: Option<Rc<WorkspaceSession>>, cx: &mut Context<Self>) {
        self.session = session;
        self.refresh_eligibility(cx);
    }

    // ------------------------------------------------------------------ search

    /// The search field. Editing does not search (Enter does); clearing it returns to the full history.
    pub fn set_search_text(&mut self, value: &str, cx: &mut Context<Self>) {
        if self.search_text == value {
            return;
        }
        self.search_text = value.to_string();
        cx.notify();
        let trimmed = value.trim();
        if trimmed.is_empty() && (self.active_query.is_some() || self.search_cancelled) {
            self.clear_search(cx);
        } else if self.search_cancelled && Some(trimmed) != self.active_query.as_deref() {
            self.search_cancelled = false;
        }
    }

    /// Starts the search for the search text now (Enter).
    pub fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.search_text.trim().to_string();
        if query.is_empty() {
            self.clear_search(cx);
            return;
        }
        let Some(session) = self.session.clone() else { return };
        let Some(tip) = self.tip_of(&session) else { return };
        if Some(query.as_str()) == self.active_query.as_deref()
            && !self.search_cancelled
            && (self.is_searching || self.page.as_ref().is_some_and(|page| page.query.as_deref() == Some(&query)))
        {
            return;
        }
        self.active_query = Some(query.clone());
        self.search_cancelled = false;
        self.page_number = 0;
        self.read(session, tip, Some(query), 0, false, cx);
    }

    /// Clears the search (Esc, the clear button) and shows the full history again.
    pub fn clear_search(&mut self, cx: &mut Context<Self>) {
        let had_search = self.active_query.is_some() || self.search_cancelled || self.is_searching;
        if !self.search_text.is_empty() {
            self.search_text.clear();
            cx.notify();
        }
        if !had_search {
            return;
        }
        self.active_query = None;
        self.search_cancelled = false;
        self.page_number = 0;
        if let Some(session) = self.session.clone()
            && let Some(tip) = self.tip_of(&session)
        {
            let select_first = self.selected_commit.is_none();
            self.read(session, tip, None, 0, select_first, cx);
        }
    }

    // ------------------------------------------------------------------ one file

    /// The file whose history is shown alone ("Only src/a.rs").
    pub fn only_file(&self) -> Option<&str> {
        self.only.as_deref()
    }

    /// "History of this file": History lists the commits of `path` alone, also under the names the file had before. The
    /// commit that is selected stays so where its list has it. The caller then shows the History view.
    pub fn show_file_history(&mut self, path: &str, of: FileHistoryOf, cx: &mut Context<Self>) {
        self.show_file_history_at(path, of, None, cx);
    }

    /// The same, with `commit` selected where the list has it (the commit of a line, in blame).
    pub fn show_file_history_at(
        &mut self,
        path: &str,
        of: FileHistoryOf,
        commit: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session.clone() else { return };
        let selected: HashSet<String> = self.selected_commit.iter().map(|item| item.commit.id.clone()).collect();
        if self.only.is_none() {
            self.whole = self.tip_of(&session).map(|tip| Whole {
                tip,
                query: self.active_query.clone().filter(|_| !self.search_cancelled),
                number: self.page_number,
                selected: self.selected_commits.iter().map(|item| item.commit.id.clone()).collect(),
                shown: self.selected_commit.as_ref().map(|item| ShownFile {
                    commit: item.commit.id.clone(),
                    parent: self.selected_parent.as_ref().map(|parent| parent.id.clone()),
                    file: self.selected_file.as_ref().map(|file| file.path.clone()),
                }),
            });
        }
        match of {
            FileHistoryOf::Shown => {}
            FileHistoryOf::Checkout => self.set_shown_branch(None, cx),
            FileHistoryOf::Branch(branch) => self.set_shown_branch(Some(branch), cx),
        }
        let Some(tip) = self.tip_of(&session) else { return };
        self.only = Some(path.to_string());
        self.wanted = None;
        self.wanted_file = None;
        self.search_text.clear();
        self.active_query = None;
        self.search_cancelled = false;
        self.page_number = 0;
        self.selected_commits.clear();
        self.select_commit(None, cx);
        self.preferred = commit.map(|id| HashSet::from([id.to_string()])).into_iter().chain([selected]).collect();
        cx.emit(HistoryEvent::CommitsAsked);
        cx.notify();
        self.read(session, tip, None, 0, true, cx);
        self.refresh_eligibility(cx);
    }

    /// The cross of "Only …" and Esc: the whole history again, at the page and with the search it had before, unless
    /// something is searched for now. The commit selected now stays so where that page has it, else the one that was
    /// selected there is again.
    pub fn show_all_commits(&mut self, cx: &mut Context<Self>) {
        if self.only.take().is_none() {
            return;
        }
        let whole = self.whole.take();
        self.search_cancelled = false;
        self.page_number = 0;
        cx.notify();
        if let Some(session) = self.session.clone()
            && let Some(tip) = self.tip_of(&session)
        {
            self.preferred = vec![self.selected_commits.iter().map(|item| item.commit.id.clone()).collect()];
            if let Some(whole) = whole.filter(|whole| whole.tip == tip)
                && self.active_query.is_none()
            {
                self.page_number = whole.number;
                self.search_text = whole.query.clone().unwrap_or_default();
                self.active_query = whole.query;
                self.preferred.push(whole.selected);
                self.back_to = whole.shown;
            }
            self.selected_commits.clear();
            let select_first = self.active_query.is_none();
            self.read(session, tip, self.active_query.clone(), self.page_number, select_first, cx);
        }
    }

    /// The comparison of the one file as its history says it (its earlier name too).
    fn entry_request(&self, commit: &CommitItem, file: &CommitFile) -> Option<DiffRequest> {
        let session = self.session.as_ref()?;
        // (a file that the commit moved on is compared with what it became, as the commit's own list shows it)
        let (path, old_path) = match &commit.renamed_to {
            Some(to) if file.code == 'D' => (to.clone(), Some(file.path.clone())),
            _ => (file.path.clone(), file.old_path.clone()),
        };
        Some(DiffRequest {
            directory: session.location.command_directory().clone(),
            path,
            old_path,
            kind: DiffKind::Commit,
            commit: Some(commit.commit.id.clone()),
            parent: commit.first_parent().map(str::to_string),
            ignore_whitespace: false,
            full_context: false,
        })
    }

    fn show_request(&mut self, request: DiffRequest, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        self.comparison.update(cx, |comparison, cx| {
            comparison.show(
                session.git.clone(),
                session.location.clone(),
                request,
                session.status.head.clone(),
                None,
                cx,
            )
        });
    }

    /// What was chosen in `commit` before one file's history took the place of the whole one.
    fn back_to_in(&self, commit: Option<&Arc<CommitItem>>) -> Option<&ShownFile> {
        self.back_to.as_ref().filter(|shown| commit.is_some_and(|commit| commit.commit.id == shown.commit))
    }

    /// What the one file's history says of the shown commit.
    fn shown_entry(&self) -> Option<&CommitFile> {
        self.only.as_ref()?;
        self.selected_commit.as_ref()?.file.as_ref()
    }

    // ------------------------------------------------------------------ selection and eligibility

    /// Applies the list's selection (multi-selection with Ctrl/Shift). `primary` drives the files.
    pub fn set_selection(
        &mut self,
        selected: Vec<Arc<CommitItem>>,
        primary: Option<Arc<CommitItem>>,
        cx: &mut Context<Self>,
    ) {
        let empty = selected.is_empty();
        let first = selected.first().cloned();
        self.selected_commits = selected;
        self.refresh_eligibility(cx);
        cx.notify();
        if primary.is_some() || empty {
            self.select_commit_from(primary.or(first), true, cx);
        }
    }

    /// Selects one commit (and only it) and shows its files.
    pub fn select_commit(&mut self, commit: Option<Arc<CommitItem>>, cx: &mut Context<Self>) {
        self.select_commit_from(commit, false, cx);
    }

    fn select_commit_from(&mut self, commit: Option<Arc<CommitItem>>, from_list: bool, cx: &mut Context<Self>) {
        if !from_list {
            let selected: Vec<Arc<CommitItem>> = commit.iter().cloned().collect();
            let same = selected.len() == self.selected_commits.len()
                && selected.iter().zip(&self.selected_commits).all(|(a, b)| Arc::ptr_eq(a, b));
            if !same {
                self.selected_commits = selected;
                self.refresh_eligibility(cx);
                cx.notify();
            }
        }
        let same_commit = match (&commit, &self.selected_commit) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.commit.id == b.commit.id,
            (None, None) => true,
            _ => false,
        };
        if same_commit {
            if !option_ptr_eq(commit.as_ref(), self.selected_commit.as_ref()) {
                self.selected_commit = commit;
                cx.notify();
            }
            return;
        }
        self.selected_commit = commit.clone();
        self.file_items = Arc::default();
        self.apply_file_filter(cx);
        self.selected_file = None;
        self.file_filter.clear();
        self.parents = match &commit {
            Some(commit) if commit.is_merge() => commit
                .commit
                .parents
                .iter()
                .enumerate()
                .map(|(index, id)| ParentChoice {
                    id: id.clone(),
                    number: index + 1,
                    label: format!("Parent {} · {}", index + 1, &id[..id.len().min(8)]),
                })
                .collect(),
            _ => Vec::new(),
        };
        let chosen = self.back_to_in(commit.as_ref()).and_then(|shown| shown.parent.as_ref());
        let chosen = self.parents.iter().find(|parent| Some(&parent.id) == chosen);
        self.selected_parent = chosen.or(self.parents.first()).cloned();
        cx.notify();
        let Some(commit) = commit else {
            self.files_task = None;
            self.files_generation += 1;
            self.is_loading_files = false;
            self.files_summary = SharedString::default();
            self.end_files_operation(false, cx);
            self.files_state.update(cx, |state, cx| state.show_content(cx));
            let hint = if self.commits.is_empty() { "" } else { "Select a commit" };
            self.comparison.update(cx, |comparison, cx| comparison.clear(hint, cx));
            return;
        };
        self.load_files(commit, true, cx);
    }

    /// Re-evaluates undo and squash (selection, status, running writes and revision reads).
    pub fn refresh_eligibility(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            self.set_eligibility(Eligibility::no(NOT_OPEN), Eligibility::no(NOT_OPEN), None, cx);
            self.set_cherry_pick(Eligibility::no(NOT_OPEN), None, cx);
            return;
        };
        let writing = self.operations.read(cx).is_writing();
        let busy = writing || self.is_reading_revisions;
        let bare = session.location.is_bare;
        self.refresh_cherry_pick(&session, bare, writing, cx);
        if self.is_other_branch() {
            // Undo and squash edit the checked-out branch: they need its own history on screen.
            self.set_eligibility(
                Eligibility::no("Show this checkout's history to undo a commit"),
                Eligibility::no("Show this checkout's history to squash commits"),
                None,
                cx,
            );
            let mut changed = false;
            for item in self.commits.iter() {
                changed |= item.set_can_undo(false);
            }
            if changed {
                cx.notify();
            }
            return;
        }
        let selected: Vec<Commit> = self.selected_commits.iter().map(|item| item.commit.clone()).collect();
        let undo_blocked = session.write_blocked(WriteKind::UndoCommit);
        let undo = offered(HistoryRules::can_undo(&selected, &session.status, bare, busy), undo_blocked.clone());
        let chain = if selected.len() >= 2 { self.loaded_chain(&session) } else { Vec::new() };
        let (squash, plan) = HistoryRules::can_squash(&selected, &chain, &session.status, bare, busy);
        let squash = offered(squash, session.write_blocked(WriteKind::Squash));
        let plan = plan.filter(|_| squash.allowed);
        self.set_eligibility(undo, squash, plan, cx);
        let tip_eligible =
            undo_blocked.is_none() && HistoryRules::can_edit_history(&session.status, bare, busy).allowed;
        let head = session.status.head.as_deref();
        let mut changed = false;
        for item in self.commits.iter() {
            let can_undo = tip_eligible && head.is_some_and(|head| item.commit.id.eq_ignore_ascii_case(head));
            changed |= item.set_can_undo(can_undo);
        }
        if changed {
            cx.notify();
        }
    }

    fn set_eligibility(
        &mut self,
        undo: Eligibility,
        squash: Eligibility,
        plan: Option<SquashPlan>,
        cx: &mut Context<Self>,
    ) {
        if self.undo != undo || self.squash != squash || self.squash_plan != plan {
            self.undo = undo;
            self.squash = squash;
            self.squash_plan = plan;
            cx.notify();
        }
    }

    /// The first-parent chain from the tip through the full-history pages read for this tip.
    fn loaded_chain(&self, session: &WorkspaceSession) -> Vec<Commit> {
        let Some(tip) = session.status.head.clone() else { return Vec::new() };
        let mut loaded: Vec<Commit> = Vec::new();
        let mut number = 0;
        while let Some(page) = self.pages.try_get(&HistoryPageKey {
            repository: session.location.common_directory.clone(),
            tip: tip.clone(),
            query: None,
            only: None,
            number,
        }) {
            loaded.extend(page.commits.iter().map(|item| item.commit.clone()));
            if !page.has_next {
                break;
            }
            number += 1;
        }
        HistoryRules::first_parent_chain(&tip, &loaded)
    }

    /// Unpushed marks: at once from the loaded first-parent chain (a subset of the truth), and the exact set after
    /// the rows from Core (`list_unpushed_commits`), off the first-row path.
    fn update_marks(&mut self, session: &Rc<WorkspaceSession>, cx: &mut Context<Self>) {
        self.apply_marks(session, cx);
        self.request_unpushed(session, cx);
    }

    fn apply_marks(&mut self, session: &Rc<WorkspaceSession>, cx: &mut Context<Self>) {
        let missing_changed = self.apply_missing_marks(session);
        if self.is_other_branch() {
            let mut changed = missing_changed;
            for item in self.commits.iter() {
                changed |= item.set_unpushed(false);
            }
            if changed {
                cx.notify();
            }
            return;
        }
        let chain = self.loaded_chain(session);
        let unpushed = HistoryRules::unpushed(&chain, &session.status);
        // (those of an earlier reading stay while HEAD and its upstream are the same, until a newer one arrives: a
        // busy repository may make that wait)
        let same = |known: &Rc<WorkspaceSession>| {
            Rc::ptr_eq(known, session)
                || known.location.git_directory == session.location.git_directory
                    && known.status.head == session.status.head
                    && known.status.upstream == session.status.upstream
                    && known.status.ahead == session.status.ahead
        };
        let exact = self.unpushed.as_ref().filter(|(known, _)| same(known)).map(|(_, ids)| ids);
        let mut changed = missing_changed;
        for item in self.commits.iter() {
            let id = item.commit.id.to_lowercase();
            changed |= item.set_unpushed(unpushed.contains(&id) || exact.is_some_and(|ids| ids.contains(&id)));
        }
        if changed {
            cx.notify();
        }
    }

    fn request_unpushed(&mut self, session: &Rc<WorkspaceSession>, cx: &mut Context<Self>) {
        self.request_missing(session, cx);
        // Another branch on screen: its rows carry the missing marks, not unpushed ones.
        if self.is_other_branch() {
            return;
        }
        let status = &session.status;
        // Nothing ahead of an upstream (or none): there is nothing to mark and nothing to read.
        if status.upstream.is_none() || status.ahead == 0 || status.head.is_none() {
            self.unpushed_task = None;
            self.unpushed_requested = Some(session.clone());
            self.unpushed = Some((session.clone(), HashSet::new()));
            return;
        }
        if self.unpushed_requested.as_ref().is_some_and(|requested| Rc::ptr_eq(requested, session)) {
            return;
        }
        self.unpushed_requested = Some(session.clone());
        let (git, location) = (session.git.clone(), session.location.clone());
        let session = session.clone();
        // (a walk through a long history ends when the task is given up)
        let cancel = Cancel::new();
        let given_up = CancelOnDrop(cancel.clone());
        let seam = self.busy_readings.clone();
        self.unpushed_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(crate::threading::guarded_read(async move {
                    seam.check("marks")?;
                    git.list_unpushed_commits_cancellable(&location, sgd_core::UNPUSHED_COMMIT_LIMIT, &cancel)
                }))
                .await;
            drop(given_up);
            // The marks stay as they are on failure; the next refresh (a new session) asks again.
            let result = match result {
                Ok(result) => result,
                Err(error) => {
                    if sgd_core::busy(&error).is_some() {
                        this.update(cx, |_, cx| cx.emit(HistoryEvent::ReadBusy)).ok();
                    }
                    return;
                }
            };
            let ids: HashSet<String> = result.ids.iter().map(|id| id.to_lowercase()).collect();
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if !this.session.as_ref().is_some_and(|current| Rc::ptr_eq(current, &session)) {
                    return;
                }
                this.unpushed = Some((session.clone(), ids));
                this.apply_marks(&session, cx);
                cx.emit(HistoryEvent::UnpushedApplied);
            })
            .ok();
        }));
    }

    // ------------------------------------------------------------------ changed files

    /// Filters the changed files by path or old path (case-insensitive substring).
    pub fn set_file_filter(&mut self, value: &str, cx: &mut Context<Self>) {
        if self.file_filter != value {
            self.file_filter = value.to_string();
            cx.notify();
            self.apply_file_filter(cx);
        }
    }

    /// Chooses the parent a merge commit's files are compared with.
    pub fn set_selected_parent(&mut self, value: Option<ParentChoice>, cx: &mut Context<Self>) {
        let Some(value) = value else { return };
        if Some(&value) == self.selected_parent.as_ref() {
            return;
        }
        let Some(commit) = self.selected_commit.clone() else { return };
        self.selected_parent = Some(value);
        self.file_items = Arc::default();
        self.apply_file_filter(cx);
        self.selected_file = None;
        cx.notify();
        self.load_files(commit, true, cx);
    }

    fn parent_id(&self) -> Option<String> {
        self.selected_parent
            .as_ref()
            .map(|parent| parent.id.clone())
            .or_else(|| self.selected_commit.as_ref().and_then(|commit| commit.first_parent().map(str::to_string)))
    }

    /// What the comparison says while no file is shown: nothing when the list has none to select, the list says why.
    fn hint(&self) -> &'static str {
        if self.visible_files.is_empty() { "" } else { FILES_PLACEHOLDER }
    }

    fn apply_file_filter(&mut self, cx: &mut Context<Self>) {
        let filter = self.file_filter.trim().to_lowercase();
        let visible: Arc<Vec<Arc<FileItem>>> = if filter.is_empty() {
            self.file_items.clone()
        } else {
            Arc::new(
                self.file_items
                    .iter()
                    .filter(|file| {
                        file.path.to_lowercase().contains(&filter)
                            || file.old_path.as_ref().is_some_and(|old| old.to_lowercase().contains(&filter))
                    })
                    .cloned()
                    .collect(),
            )
        };
        if !Arc::ptr_eq(&visible, &self.visible_files) {
            self.visible_files = visible;
            cx.notify();
        }
        if !self.file_items.is_empty() && self.visible_files.is_empty() {
            let message = format!("No changed file matches “{}”", self.file_filter.trim());
            self.files_state.update(cx, |state, cx| state.show_empty(message, None, None, cx));
        } else if !self.file_items.is_empty() {
            self.files_state.update(cx, |state, cx| state.show_content(cx));
        }
        if !self.file_items.is_empty() {
            self.set_files_summary(self.describe_files(), cx);
        }
        if let Some(selected) = &self.selected_file
            && !filter.is_empty()
            && !self.visible_files.iter().any(|file| Arc::ptr_eq(file, selected))
        {
            // The shown file no longer matches: the comparison goes back to its placeholder (R32).
            self.selected_file = None;
            cx.notify();
            let hint = self.hint();
            self.comparison.update(cx, |comparison, cx| comparison.clear(hint, cx));
        }
    }

    fn set_files_summary(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text = text.into();
        if self.files_summary != text {
            self.files_summary = text;
            cx.notify();
        }
    }

    fn describe_files(&self) -> String {
        let total = self.file_items.len();
        let noun = if total == 1 { "changed file" } else { "changed files" };
        let text = if self.visible_files.len() == total {
            format!("{} {noun}", group(total))
        } else {
            format!("{} of {} {noun}", group(self.visible_files.len()), group(total))
        };
        if self.selected_commit.as_ref().is_some_and(|commit| commit.is_root()) {
            format!("{text} · root commit")
        } else {
            text
        }
    }

    pub fn select_file(&mut self, file: Option<Arc<FileItem>>, cx: &mut Context<Self>) {
        if !option_ptr_eq(file.as_ref(), self.selected_file.as_ref()) {
            self.selected_file = file.clone();
            cx.notify();
        }
        match file {
            None => {
                let hint = self.hint();
                self.comparison.update(cx, |comparison, cx| comparison.clear(hint, cx))
            }
            Some(file) => self.show_file(&file, cx),
        }
    }

    pub fn request_for(&self, file: &FileItem) -> Option<DiffRequest> {
        let session = self.session.as_ref()?;
        let commit = self.selected_commit.as_ref()?;
        // (the one file of a file's history keeps the earlier name that the history found for it)
        let entry = self.shown_entry().filter(|entry| entry.path == file.path);
        Some(DiffRequest {
            directory: session.location.command_directory().clone(),
            path: file.path.clone(),
            old_path: entry.map_or_else(|| file.old_path.clone(), |entry| entry.old_path.clone()),
            kind: DiffKind::Commit,
            commit: Some(commit.commit.id.clone()),
            parent: self.parent_id(),
            ignore_whitespace: false,
            full_context: false,
        })
    }

    fn show_file(&mut self, file: &FileItem, cx: &mut Context<Self>) {
        if let Some(request) = self.request_for(file) {
            self.show_request(request, cx);
        }
    }

    // ------------------------------------------------------------------ entering and leaving

    /// A different checkout was opened: nothing of the previous one stays.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.reset_branch(cx);
        self.wanted = None;
        self.wanted_file = None;
        self.cancel_revision_read(cx);
        self.unpushed_task = None;
        self.unpushed = None;
        self.unpushed_requested = None;
        self.commits_task = None;
        self.files_task = None;
        self.count_task = None;
        self.commits_generation += 1;
        self.files_generation += 1;
        self.page = None;
        self.reading = None;
        self.page_number = 0;
        self.pages.clear();
        self.files.clear();
        self.counts.clear();
        self.commits = Arc::default();
        self.selected_commits.clear();
        self.selected_commit = None;
        self.file_items = Arc::default();
        self.visible_files = Arc::default();
        self.selected_file = None;
        self.parents.clear();
        self.selected_parent = None;
        self.search_text.clear();
        self.active_query = None;
        self.only = None;
        self.whole = None;
        self.preferred.clear();
        self.back_to = None;
        self.search_cancelled = false;
        self.resume_on_enter = false;
        self.is_loading_commits = false;
        self.is_loading_files = false;
        self.is_searching = false;
        self.set_summary("Commits at the selected checkout", None);
        self.files_summary = SharedString::default();
        self.end_commits_operation(false, cx);
        self.end_files_operation(false, cx);
        self.commits_state.update(cx, |state, cx| state.show_content(cx));
        self.files_state.update(cx, |state, cx| state.show_content(cx));
        self.comparison.update(cx, |comparison, cx| comparison.clear("", cx));
        self.raise_paging(cx);
        self.refresh_eligibility(cx);
        cx.notify();
    }

    /// The History view became visible (or the checkout was refreshed while it is visible).
    pub fn enter(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        self.read_branches(&session, cx);
        let Some(tip) = self.tip_of(&session) else {
            self.set_summary("This checkout has no commits", None);
            if !self.commits.is_empty() {
                self.commits = Arc::default();
                cx.notify();
            }
            self.commits_state.update(cx, |state, cx| state.show_empty("This checkout has no commits", None, None, cx));
            self.refresh_eligibility(cx);
            return;
        };
        if self.search_cancelled && !self.resume_on_enter {
            self.refresh_eligibility(cx);
            return;
        }
        let repository = session.location.common_directory.clone();
        if let Some(shown) = self.page.clone()
            && shown.tip == tip
            && shown.query == self.active_query
            && shown.only == self.only
            && shown.number == self.page_number
            && !self.is_loading_commits
            && !self.resume_on_enter
        {
            // Unchanged History: keep rows, selection, scroll positions and the completed comparison.
            self.update_marks(&session, cx);
            self.refresh_eligibility(cx);
            if shown.query.is_none() && shown.only.is_none() && shown.has_next {
                self.read_count(&session, &tip, cx); // a count dropped by leaving resumes (no-op when known)
            }
            if let Some(file) = self.selected_file.clone() {
                self.show_file(&file, cx);
            } else if let Some(commit) = self.selected_commit.clone()
                && self.file_items.is_empty()
                && !self.is_loading_files
            {
                self.load_files(commit, true, cx);
            }
            return;
        }
        self.resume_on_enter = false;
        if self.page.as_ref().is_some_and(|page| page.tip != tip) {
            // The tip moved (commit, undo, squash, pull): its pages are stale; start again at the newest commit.
            self.page_number = 0;
            self.selected_commits.clear();
        }
        let key = HistoryPageKey {
            repository,
            tip: tip.clone(),
            query: self.active_query.clone(),
            only: self.only.clone(),
            number: self.page_number,
        };
        if self.is_loading_commits && self.reading.as_ref() == Some(&key) {
            return;
        }
        let select_first = self.active_query.is_none();
        self.read(session, tip, self.active_query.clone(), self.page_number, select_first, cx);
    }

    /// The History view was hidden: unfinished reads are dropped (a search resumes on return), completed results
    /// stay.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        if self.is_loading_commits {
            self.commits_task = None;
            self.commits_generation += 1;
            self.reading = None;
            self.is_loading_commits = false;
            let was_search = self.is_searching;
            self.is_searching = false;
            self.resume_on_enter = true;
            self.page = None;
            if was_search {
                self.set_summary("Search paused · it continues when you return to History", None);
            }
            self.commits_state.update(cx, |state, cx| state.show_content(cx));
            self.end_commits_operation(true, cx);
            cx.notify();
        }
        self.count_task = None;
        if self.is_loading_files {
            self.files_task = None;
            self.files_generation += 1;
            self.is_loading_files = false;
            self.file_items = Arc::default();
            self.apply_file_filter(cx);
            self.selected_file = None;
            self.files_summary = SharedString::default();
            self.files_state.update(cx, |state, cx| state.show_content(cx));
            self.end_files_operation(true, cx);
            cx.notify();
        }
        let hint = self.hint();
        self.comparison.update(cx, |comparison, cx| comparison.suspend(hint, cx));
    }

    // ------------------------------------------------------------------ paging

    pub fn newer_page(&mut self, cx: &mut Context<Self>) {
        if !self.can_go_newer() {
            return;
        }
        let Some(session) = self.session.clone() else { return };
        let Some(tip) = self.tip_of(&session) else { return };
        self.page_number -= 1;
        let select_first = self.active_query.is_none();
        self.read(session, tip, self.active_query.clone(), self.page_number, select_first, cx);
    }

    pub fn older_page(&mut self, cx: &mut Context<Self>) {
        if !self.can_go_older() {
            return;
        }
        let Some(session) = self.session.clone() else { return };
        let Some(tip) = self.tip_of(&session) else { return };
        self.page_number += 1;
        let select_first = self.active_query.is_none();
        self.read(session, tip, self.active_query.clone(), self.page_number, select_first, cx);
    }

    fn raise_paging(&mut self, cx: &mut Context<Self>) {
        cx.emit(HistoryEvent::PagingChanged);
        cx.notify();
    }

    /// Retries the last read (Try again).
    pub fn retry_commits(&mut self, cx: &mut Context<Self>) {
        self.search_cancelled = false;
        if let Some(session) = self.session.clone()
            && let Some(tip) = self.tip_of(&session)
        {
            let select_first = self.active_query.is_none();
            self.read(session, tip, self.active_query.clone(), self.page_number, select_first, cx);
        }
    }

    // ------------------------------------------------------------------ reading pages

    fn read(
        &mut self,
        session: Rc<WorkspaceSession>,
        tip: String,
        query: Option<String>,
        number: usize,
        select_first: bool,
        cx: &mut Context<Self>,
    ) {
        let only = self.only.clone();
        let key = HistoryPageKey {
            repository: session.location.common_directory.clone(),
            tip: tip.clone(),
            query: query.clone(),
            only: only.clone(),
            number,
        };
        if let Some(cached) = self.pages.try_get(&key) {
            self.commits_task = None;
            self.commits_generation += 1;
            self.reading = None;
            self.end_commits_operation(false, cx);
            self.is_searching = false;
            self.apply_page(&session, cached, select_first, cx);
            return;
        }

        self.commits_generation += 1;
        let generation = self.commits_generation;
        self.reading = Some(key.clone());
        self.is_loading_commits = true;
        self.is_searching = query.is_some();
        let previous_primary = self.selected_commit.as_ref().map(|item| item.commit.id.clone());
        let previous_selection: HashSet<String> =
            self.selected_commits.iter().map(|item| item.commit.id.clone()).collect();
        self.commits = Arc::default();
        self.selected_commits.clear();
        cx.notify();
        let text = match &query {
            None if number == 0 => "Reading commits…".to_string(),
            None => "Reading older commits…".to_string(),
            Some(query) if looks_like_commit_id(query) => format!("Searching for commit {query}…"),
            Some(_) => "Searching commit messages…".to_string(),
        };
        match &query {
            None => self.set_summary("Reading commits…", Some(format!("Reading commits at {}", short(&tip)))),
            Some(query) => {
                self.set_summary("Searching…", Some(format!("Searching for “{query}” · Esc clears the search")))
            }
        }
        let loading = match &query {
            None => "Reading commits…".to_string(),
            Some(query) => format!("Searching for “{query}”…"),
        };
        self.commits_state.update(cx, |state, cx| state.show_loading(loading, cx));
        self.end_commits_operation(false, cx);
        // The first page is automatic (it does not clear an error); paging and searching are the user's.
        let options =
            if query.is_none() && number == 0 { OperationOptions::BACKGROUND_READ } else { OperationOptions::READ };
        let operation = self.operations.update(cx, |tracker, cx| tracker.start(text, options, cx)).ok();
        let cancel = operation.as_ref().map(|operation| operation.cancel().clone());
        self.commits_operation = operation;
        let (git, location) = (session.git.clone(), session.location.clone());
        let read_query = query.clone();
        let read_tip = tip.clone();
        let seam = self.busy_readings.clone();
        // A file's history goes on where the page before it ended.
        let before = only.as_ref().and_then(|_| number.checked_sub(1)).and_then(|before| {
            let key = HistoryPageKey { number: before, ..key.clone() };
            self.pages.try_get(&key).and_then(|page| page.next.clone())
        });
        // Its walk ends when the operation is cancelled, and when the task is given up.
        let walk = Cancel::new();
        let given_up = CancelOnDrop(walk.clone());
        let linked = cancel.as_ref().map(|cancel| {
            let walk = walk.clone();
            cancel.on_cancel(move || walk.cancel())
        });
        let listed = only.clone();
        self.commits_task = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_spawn(crate::threading::guarded_read(async move {
                seam.check("page")?;
                let Some(path) = listed else {
                    let page = match &read_query {
                        None => git.history_page(&location, &read_tip, number, PAGE_SIZE),
                        Some(query) => git.history_search_page(&location, &read_tip, query, number, PAGE_SIZE),
                    }?;
                    let items: Vec<Arc<CommitItem>> =
                        page.items.into_iter().map(|commit| Arc::new(CommitItem::new(commit))).collect();
                    return anyhow::Ok((items, page.has_next, None, true));
                };
                let request = FileHistoryRequest {
                    tip: read_tip,
                    path: path.clone().into_bytes(),
                    follow: true,
                    search: read_query.unwrap_or_default(),
                    from: before.map_or(FileHistoryFrom::Page(number), FileHistoryFrom::Place),
                    page_size: PAGE_SIZE,
                };
                let page = git.file_history(&location, &request, &walk)?;
                let items: Vec<Arc<CommitItem>> = page
                    .entries
                    .into_iter()
                    .map(|entry| {
                        let file = entry.files.into_iter().next();
                        Arc::new(CommitItem::of_file(entry.commit, file, &path, entry.renamed_to))
                    })
                    .collect();
                anyhow::Ok((items, page.next.is_some(), page.next, page.tip_has_it))
            }));
            let outcome = unless_cancelled(read, cancel).await;
            drop((given_up, linked));
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if generation != this.commits_generation {
                    return;
                }
                match outcome {
                    None => this.commits_cancelled(query, cx),
                    Some(Err(error)) => this.commits_failed(query, &error, cx),
                    Some(Ok((items, has_next, next, has_file))) => {
                        if has_next && !items.is_empty() {
                            this.page_size = Some(items.len());
                        }
                        let page = Arc::new(HistoryPage {
                            tip,
                            query: query.clone(),
                            only,
                            number,
                            commits: Arc::new(items),
                            has_next,
                            next,
                            has_file,
                        });
                        this.pages.set(key, page.clone());
                        this.reading = None;
                        this.select_preferred(&page.commits, cx);
                        this.restore_selection(previous_primary.as_deref(), &previous_selection, &page.commits, cx);
                        // C#: `ApplyPartial` selects the newest commit when nothing was restored, before the page
                        // completes and `ApplyPage` could reselect the commit shown before (after a moved tip, the
                        // old tip). This port has no partial rows, so the full page does it.
                        if query.is_none() && select_first && this.selected_commits.is_empty() {
                            this.select_commit(page.commits.first().cloned(), cx);
                        }
                        this.apply_page(&session, page, select_first, cx);
                        cx.emit(if query.is_none() {
                            HistoryEvent::CommitsApplied
                        } else {
                            HistoryEvent::SearchResultsApplied
                        });
                    }
                }
            })
            .ok();
        }));
    }

    fn commits_cancelled(&mut self, query: Option<String>, cx: &mut Context<Self>) {
        self.commits_task = None;
        self.reading = None;
        self.page = None;
        self.is_loading_commits = false;
        self.is_searching = false;
        let this = cx.entity().downgrade();
        match &query {
            Some(query) => {
                self.search_cancelled = true;
                self.set_summary(
                    "Search cancelled · edit the query or press Enter to retry",
                    Some(format!(
                        "The search for “{query}” was cancelled. Edit the query or press Enter to search again."
                    )),
                );
                let again: crate::Handler = Rc::new(move |_, cx| {
                    this.update(cx, |this, cx| {
                        this.search_cancelled = false;
                        this.search(cx);
                    })
                    .ok();
                });
                self.commits_state.update(cx, |state, cx| {
                    state.show_empty("Search cancelled", Some("Search again".into()), Some(again), cx)
                });
            }
            None => {
                self.set_summary("Reading commits was cancelled", None);
                let again: crate::Handler = Rc::new(move |_, cx| {
                    this.update(cx, |this, cx| this.retry_commits(cx)).ok();
                });
                self.commits_state.update(cx, |state, cx| {
                    state.show_empty("Reading commits was cancelled", Some("Try again".into()), Some(again), cx)
                });
            }
        }
        self.end_commits_operation(true, cx);
        // The list is empty now: the files pane and the comparison do not keep a commit the list no longer shows.
        if self.selected_commit.is_some() {
            self.select_commit(None, cx);
        }
        self.raise_paging(cx);
    }

    fn commits_failed(&mut self, query: Option<String>, error: &anyhow::Error, cx: &mut Context<Self>) {
        self.reading = None;
        self.is_loading_commits = false;
        self.is_searching = false;
        if sgd_core::busy(error).is_some() {
            self.commits_busy(query, error, cx);
            return;
        }
        let summary = if query.is_none() { "Unable to read history" } else { "Unable to search history" };
        let reason = crate::operations::OperationError::from_error(error, None).summary;
        self.set_summary(summary, Some(format!("{summary}: {reason}")));
        let this = cx.entity().downgrade();
        let again: crate::Handler = Rc::new(move |_, cx| {
            this.update(cx, |this, cx| this.retry_commits(cx)).ok();
        });
        let message = format!("{summary}. {reason}");
        self.commits_state.update(cx, |state, cx| state.show_error(message, Some("Try again".into()), Some(again), cx));
        if let Some(operation) = self.commits_operation.take() {
            self.operations.update(cx, |tracker, cx| tracker.fail_with(operation.id(), error, cx));
        }
        self.raise_paging(cx);
    }

    fn restore_selection(
        &mut self,
        primary: Option<&str>,
        selection: &HashSet<String>,
        rows: &[Arc<CommitItem>],
        cx: &mut Context<Self>,
    ) {
        if selection.is_empty() && primary.is_none() || !self.selected_commits.is_empty() {
            return;
        }
        let restored: Vec<Arc<CommitItem>> =
            rows.iter().filter(|item| selection.contains(&item.commit.id)).cloned().collect();
        if restored.is_empty() {
            return;
        }
        let focused = restored
            .iter()
            .find(|item| Some(item.commit.id.as_str()) == primary)
            .cloned()
            .or_else(|| restored.first().cloned());
        self.set_selection(restored, focused, cx);
    }

    /// Selects what the question for this page wants selected, where the page has it.
    fn select_preferred(&mut self, rows: &[Arc<CommitItem>], cx: &mut Context<Self>) {
        let of = |ids: HashSet<String>| -> Vec<Arc<CommitItem>> {
            rows.iter().filter(|row| ids.contains(&row.commit.id)).cloned().collect()
        };
        if let Some(found) = std::mem::take(&mut self.preferred).into_iter().map(of).find(|found| !found.is_empty()) {
            let first = found.first().cloned();
            self.set_selection(found, first, cx);
        }
    }

    /// A page from the cache has rows of its own: where none of the selected rows is among them (another list was
    /// shown in between, as one file's history), the same commits are selected among them.
    fn reselect_by_id(&mut self, rows: &[Arc<CommitItem>], cx: &mut Context<Self>) {
        let among = |kept: &Arc<CommitItem>| rows.iter().any(|row| Arc::ptr_eq(row, kept));
        if self.selected_commits.is_empty() || self.selected_commits.iter().any(among) {
            return;
        }
        let ids: HashSet<String> = self.selected_commits.iter().map(|item| item.commit.id.clone()).collect();
        let primary = self.selected_commit.as_ref().map(|item| item.commit.id.clone());
        let found: Vec<Arc<CommitItem>> = rows.iter().filter(|row| ids.contains(&row.commit.id)).cloned().collect();
        let Some(first) = found.first().cloned() else { return };
        let shown = found.iter().find(|row| Some(&row.commit.id) == primary.as_ref()).cloned().unwrap_or(first);
        self.set_selection(found, Some(shown), cx);
    }

    fn apply_page(
        &mut self,
        session: &Rc<WorkspaceSession>,
        page: Arc<HistoryPage>,
        select_first: bool,
        cx: &mut Context<Self>,
    ) {
        self.page = Some(page.clone());
        self.is_loading_commits = false;
        self.is_searching = false;
        self.end_commits_operation(false, cx);
        let same = Arc::ptr_eq(&self.commits, &page.commits)
            || self.commits.len() == page.commits.len()
                && self.commits.iter().zip(page.commits.iter()).all(|(a, b)| Arc::ptr_eq(a, b));
        if !same {
            self.commits = page.commits.clone();
        }
        cx.notify();
        if page.commits.is_empty() {
            let this = cx.entity().downgrade();
            match (&page.query, &page.only) {
                (None, None) => {
                    self.commits_state.update(cx, |state, cx| state.show_empty("No commits", None, None, cx))
                }
                (None, Some(path)) => {
                    let all: crate::Handler = Rc::new(move |_, cx| {
                        this.update(cx, |this, cx| this.show_all_commits(cx)).ok();
                    });
                    let branch = self.shown_branch_name(session).unwrap_or_else(|| "This checkout".into());
                    let message = if page.has_file {
                        format!(
                            "{branch} has {path}, but no commit to list for it: it came in with a merge, or a Git \
                             setting hides the commit"
                        )
                    } else {
                        format!("{branch} has no {path}")
                    };
                    self.commits_state.update(cx, |state, cx| {
                        state.show_empty(message, Some("Show all commits".into()), Some(all), cx)
                    });
                }
                (Some(query), only) => {
                    let clear: crate::Handler = Rc::new(move |_, cx| {
                        this.update(cx, |this, cx| this.clear_search(cx)).ok();
                    });
                    let message = match only {
                        None => format!("No commit matches “{query}”"),
                        Some(path) => format!("No commit of {path} matches “{query}”"),
                    };
                    self.commits_state.update(cx, |state, cx| {
                        state.show_empty(message, Some("Clear search".into()), Some(clear), cx)
                    });
                }
            }
        } else {
            self.commits_state.update(cx, |state, cx| state.show_content(cx));
        }
        let pending = self.take_pending_selection(&page.commits);
        if let Some(first) = pending.first().cloned() {
            self.set_selection(pending, Some(first), cx);
        }
        self.select_preferred(&page.commits, cx);
        self.reselect_by_id(&page.commits, cx);
        if self.selected_commits.is_empty() {
            let reselect = self
                .selected_commit
                .as_ref()
                .and_then(|selected| page.commits.iter().find(|item| item.commit.id == selected.commit.id).cloned());
            if let Some(reselect) = reselect {
                self.set_selection(vec![reselect.clone()], Some(reselect), cx);
            } else if select_first && !page.commits.is_empty() {
                self.select_commit(page.commits.first().cloned(), cx);
            } else if self.selected_commit.is_some() {
                // The shown commit is not in the list (a search without it, or no match at all): the files pane and
                // the comparison show the empty selection until a row is selected.
                self.select_commit(None, cx);
            }
        }
        self.update_summary(session, &page);
        self.update_marks(session, cx);
        self.refresh_eligibility(cx);
        self.raise_paging(cx);
        if page.query.is_none() && page.only.is_none() && page.number == 0 && page.has_next {
            self.read_count(session, &page.tip, cx);
        }
        self.find_wanted(cx);
    }

    fn update_summary(&mut self, session: &WorkspaceSession, page: &HistoryPage) {
        let count = page.commits.len();
        let size = self.page_size.unwrap_or(count);
        let first = page.number * size + 1;
        let last = (first + count).saturating_sub(1);
        match &page.query {
            None => {
                if count == 0 {
                    self.set_summary("No commits", None);
                    return;
                }
                // (the commits of one file are not counted ahead: that is a walk through the whole history)
                let total = if !page.has_next {
                    Some(last as u64)
                } else if page.only.is_some() {
                    None
                } else {
                    self.counts.try_get(&(session.location.common_directory.clone(), page.tip.clone()))
                };
                let range = format!("{}–{}", group(first), group(last));
                let branch =
                    self.shown_branch_name(session).unwrap_or_else(|| format!("detached HEAD at {}", short(&page.tip)));
                let changed = page.only.as_ref().map(|path| format!(" that changed {path}")).unwrap_or_default();
                match total {
                    Some(all) => self.set_summary(
                        format!("{range} of {}", group(all as usize)),
                        Some(format!("Commits {range} of {}{changed} on {branch}", group(all as usize))),
                    ),
                    None if page.only.is_some() => self.set_summary(
                        range.clone(),
                        Some(format!("Commits {range}{changed} on {branch}, more on the next page")),
                    ),
                    None => self
                        .set_summary(range.clone(), Some(format!("Commits {range} on {branch} (counting the rest…)"))),
                }
            }
            Some(query) => {
                let plural = |n: usize, one: &str, many: &str| if n == 1 { one.to_string() } else { many.to_string() };
                if count == 0 {
                    self.set_summary("No matching commits", Some(format!("No commit matches “{query}”")));
                } else if page.number == 0 && !page.has_next {
                    self.set_summary(
                        format!("{} {}", group(count), plural(count, "match", "matches")),
                        Some(format!("{} {} match “{query}”", group(count), plural(count, "commit", "commits"))),
                    );
                } else {
                    let more = if page.has_next { " · more on the next page" } else { "" };
                    self.set_summary(
                        format!("Matches {}–{}", group(first), group(last)),
                        Some(format!("Commits {}–{} matching “{query}”{more}", group(first), group(last))),
                    );
                }
            }
        }
    }

    /// The repository was busy: the rows of the last reading of the same list stay, and it is read again with the
    /// next refresh. Nothing is said in the status row.
    fn commits_busy(&mut self, query: Option<String>, error: &anyhow::Error, cx: &mut Context<Self>) {
        self.end_commits_operation(false, cx);
        let same_list = |page: &Arc<HistoryPage>| page.query == query && page.only == self.only;
        match (self.page.clone().filter(same_list), self.session.clone()) {
            (Some(page), Some(session)) => {
                self.commits = page.commits.clone();
                let shown = self.selected_commit.as_ref().map(|item| item.commit.id.clone());
                self.selected_commits =
                    page.commits.iter().filter(|item| Some(&item.commit.id) == shown.as_ref()).cloned().collect();
                self.commits_state.update(cx, |state, cx| state.show_content(cx));
                self.update_summary(&session, &page);
            }
            _ => {
                self.page = None;
                let this = cx.entity().downgrade();
                let again: crate::Handler = Rc::new(move |_, cx| {
                    this.update(cx, |this, cx| this.retry_commits(cx)).ok();
                });
                self.set_summary("Not read yet", Some(error.to_string()));
                self.commits_state
                    .update(cx, |state, cx| state.show_empty(BUSY_IN_SHORT, Some("Try again".into()), Some(again), cx));
            }
        }
        cx.emit(HistoryEvent::ReadBusy);
        self.raise_paging(cx);
    }

    fn set_summary(&mut self, summary: impl Into<SharedString>, tooltip: Option<String>) {
        let summary = summary.into();
        self.summary_tooltip = tooltip.map(SharedString::from).unwrap_or_else(|| summary.clone());
        self.summary = summary;
    }

    fn read_count(&mut self, session: &Rc<WorkspaceSession>, tip: &str, cx: &mut Context<Self>) {
        let key = (session.location.common_directory.clone(), tip.to_string());
        if self.counts.try_get(&key).is_some() {
            return;
        }
        let (git, location, tip) = (session.git.clone(), session.location.clone(), tip.to_string());
        let cancel = Cancel::new();
        let given_up = CancelOnDrop(cancel.clone());
        let seam = self.busy_readings.clone();
        self.count_task = Some(cx.spawn(async move |this, cx| {
            let count = cx
                .background_spawn(crate::threading::guarded_read(async move {
                    seam.check("count")?;
                    git.count_commits_cancellable(&location, &tip, &cancel)
                }))
                .await;
            drop(given_up);
            // The range shows without a total when the count fails.
            let count = match count {
                Ok(count) => count,
                Err(error) => {
                    if sgd_core::busy(&error).is_some() {
                        this.update(cx, |_, cx| cx.emit(HistoryEvent::ReadBusy)).ok();
                    }
                    return;
                }
            };
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                this.counts.set(key.clone(), count);
                if let Some(page) = this.page.clone()
                    && page.query.is_none()
                    && page.tip == key.1
                    && let Some(session) = this.session.clone()
                {
                    this.update_summary(&session, &page);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn end_commits_operation(&mut self, cancelled: bool, cx: &mut Context<Self>) {
        if let Some(operation) = self.commits_operation.take() {
            end_operation(&self.operations, operation, cancelled, cx);
        }
    }

    fn end_files_operation(&mut self, cancelled: bool, cx: &mut Context<Self>) {
        if let Some(operation) = self.files_operation.take() {
            end_operation(&self.operations, operation, cancelled, cx);
        }
    }

    // ------------------------------------------------------------------ reading changed files

    fn load_files(&mut self, commit: Arc<CommitItem>, select_first: bool, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        let parent = self.parent_id();
        let key = (session.location.common_directory.clone(), commit.commit.id.clone(), parent.clone());
        if let Some(cached) = self.files.try_get(&key) {
            self.files_task = None;
            self.files_generation += 1;
            self.end_files_operation(false, cx);
            self.apply_files(cached, select_first, cx);
            return;
        }
        self.files_generation += 1;
        let generation = self.files_generation;
        self.is_loading_files = true;
        self.set_files_summary("Reading changed files…", cx);
        cx.notify();
        self.files_state.update(cx, |state, cx| state.show_loading("Reading changed files…", cx));
        // In a file's history the file's comparison shows at once; the commit's files follow.
        match self.shown_entry().and_then(|entry| self.entry_request(&commit, entry)) {
            Some(request) => self.show_request(request, cx),
            None => self.comparison.update(cx, |comparison, cx| comparison.clear("", cx)),
        }
        self.end_files_operation(false, cx);
        let operation = self
            .operations
            .update(cx, |tracker, cx| {
                tracker.start("Reading files in this commit…", OperationOptions::BACKGROUND_READ, cx)
            })
            .ok();
        let cancel = operation.as_ref().map(|operation| operation.cancel().clone());
        self.files_operation = operation;
        let (git, location) = (session.git.clone(), session.location.clone());
        let id = commit.commit.id.clone();
        let read_parent = parent.clone();
        let seam = self.busy_readings.clone();
        self.files_task = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_spawn(crate::threading::guarded_read(async move {
                seam.check("files")?;
                let (files, may_be_kept) = git.commit_files_to_keep(&location, &id, read_parent.as_deref())?;
                let items: Vec<_> = files.iter().map(|file| Arc::new(FileItem::from_commit_file(file))).collect();
                anyhow::Ok((Arc::new(items), may_be_kept))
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
                    Some(Ok((items, may_be_kept))) => {
                        if may_be_kept {
                            this.files.set(key, items.clone());
                        }
                        let current =
                            this.selected_commit.as_ref().is_some_and(|selected| Arc::ptr_eq(selected, &commit));
                        if current && this.parent_id() == parent {
                            this.apply_files(items, select_first, cx);
                        }
                    }
                }
            })
            .ok();
        }));
    }

    fn reload_files_handler(&self, cx: &mut Context<Self>) -> crate::Handler {
        let this = cx.entity().downgrade();
        Rc::new(move |_, cx| {
            this.update(cx, |this, cx| {
                if let Some(again) = this.selected_commit.clone() {
                    this.load_files(again, true, cx);
                }
            })
            .ok();
        })
    }

    fn files_cancelled(&mut self, cx: &mut Context<Self>) {
        self.files_task = None;
        self.is_loading_files = false;
        self.set_files_summary("", cx);
        let again = self.reload_files_handler(cx);
        self.files_state.update(cx, |state, cx| {
            state.show_empty("Reading changed files was cancelled", Some("Try again".into()), Some(again), cx)
        });
        self.end_files_operation(true, cx);
        cx.notify();
    }

    fn files_failed(&mut self, error: &anyhow::Error, cx: &mut Context<Self>) {
        self.is_loading_files = false;
        if sgd_core::busy(error).is_some() {
            // (read again with the next refresh; nothing is said in the status row)
            self.end_files_operation(false, cx);
            self.set_files_summary("Not read yet", cx);
            let again = self.reload_files_handler(cx);
            self.files_state
                .update(cx, |state, cx| state.show_empty(BUSY_IN_SHORT, Some("Try again".into()), Some(again), cx));
            cx.emit(HistoryEvent::ReadBusy);
            cx.notify();
            return;
        }
        self.set_files_summary("Unable to load changed files", cx);
        let again = self.reload_files_handler(cx);
        let reason = crate::operations::OperationError::from_error(error, None).summary;
        let message = format!("Unable to load the changed files. {reason}");
        self.files_state.update(cx, |state, cx| state.show_error(message, Some("Try again".into()), Some(again), cx));
        if let Some(operation) = self.files_operation.take() {
            self.operations.update(cx, |tracker, cx| tracker.fail_with(operation.id(), error, cx));
        }
        cx.notify();
    }

    fn apply_files(&mut self, items: Arc<Vec<Arc<FileItem>>>, select_first: bool, cx: &mut Context<Self>) {
        self.is_loading_files = false;
        self.end_files_operation(false, cx);
        let empty = items.is_empty();
        self.file_items = items;
        cx.notify();
        if empty {
            self.visible_files = Arc::default();
            self.files_state.update(cx, |state, cx| state.show_empty(NOTHING_IN_COMMIT, None, None, cx));
            let root = self.selected_commit.as_ref().is_some_and(|commit| commit.is_root());
            self.set_files_summary(if root { "No files to show · root commit" } else { NO_FILES_IN_COMMIT }, cx);
        } else {
            self.apply_file_filter(cx);
        }
        cx.emit(HistoryEvent::FilesApplied);
        let wanted = self.take_wanted_file();
        let own = self
            .selected_commit
            .as_ref()
            .and_then(|commit| self.shown_entry().and_then(|entry| self.entry_request(commit, entry)));
        if select_first && wanted.is_some() {
            self.select_file(wanted, cx);
        } else if select_first && let Some(request) = own {
            // The file of a file's history is selected among the commit's files, where the list has it.
            match self.visible_files.iter().find(|file| file.path == request.path).cloned() {
                Some(found) => self.select_file(Some(found), cx),
                None => self.show_request(request, cx),
            }
        } else if select_first && let Some(first) = self.visible_files.first() {
            let chosen = self.back_to_in(self.selected_commit.as_ref()).and_then(|shown| shown.file.as_deref());
            let file =
                self.visible_files.iter().find(|file| Some(file.path.as_str()) == chosen).unwrap_or(first).clone();
            self.select_file(Some(file), cx);
        } else if empty {
            self.comparison.update(cx, |comparison, cx| comparison.clear(NOTHING_IN_COMMIT, cx));
        }
        self.back_to = None;
    }
}

fn end_operation(
    operations: &Entity<OperationTracker>,
    operation: OperationHandle,
    cancelled: bool,
    cx: &mut Context<HistoryWorkflow>,
) {
    operations.update(cx, |tracker, cx| {
        if cancelled {
            tracker.cancelled(operation.id(), cx);
        } else {
            tracker.complete(operation.id(), None, Vec::new(), cx);
        }
    });
}

fn option_ptr_eq<T>(a: Option<&Arc<T>>, b: Option<&Arc<T>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

/// The History search treats this text as a commit ID first (C#: `LooksLikeCommitId`).
pub fn looks_like_commit_id(query: &str) -> bool {
    sgd_core::looks_like_commit_id(query)
}

fn short(id: &str) -> &str {
    &id[..id.len().min(8)]
}

fn estimate_page(page: &Arc<HistoryPage>) -> i64 {
    256 + page.next.as_ref().map_or(0, |place| place.bytes() as i64)
        + page
            .commits
            .iter()
            .map(|item| 320 + 2 * (item.commit.subject.len() + item.commit.author.len()) as i64)
            .sum::<i64>()
}

fn estimate_files(files: &Arc<Vec<Arc<FileItem>>>) -> i64 {
    64 + files
        .iter()
        .map(|file| 200 + 2 * (file.path.len() + file.old_path.as_ref().map_or(0, String::len)) as i64)
        .sum::<i64>()
}
