//! The page "Compare branches": the two sides, what is shown of them (the commits only one side has and the files changed
//! there since the split, or every file that differs between the tips) and the selected file's comparison. New in the Rust
//! edition; no C# file. The design is `docs/DESIGN.md`, "Compare branches".
//!
//! Three reads, each with its own generation: the *pair* (the repository's stamp, the branches, the counts and the base),
//! then the *commits* of the view's page and the *files* of the view or of the selected commit. A newer request, leaving
//! the page or closing the checkout ends the walk. Commits never change, so what was read of two of them is cached.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use chrono::Utc;
use gpui::{AppContext as _, Context, Entity, EventEmitter, SharedString, Task};
use sgd_core::{BranchComparison, Cancel, CommonCommit, DiffKind, DiffRequest, Linked, RepositoryStatus};

use super::change_selection::group;
use super::history_workflow::{NO_FILES_IN_COMMIT, NOTHING_IN_COMMIT, branch_list};
use super::workspace_controller::{BUSY_IN_SHORT, BusyReadings};
use super::{CommitItem, ComparisonWorkflow, FileItem, HistoryBranch, WorkspaceSession};
use crate::caching::LruCache;
use crate::comparison::ComparisonService;
use crate::operations::{OperationError, OperationHandle, OperationOptions, OperationTracker};
use crate::shell::ViewState;
use crate::threading::unless_cancelled;

/// One side of the comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompareSide {
    /// A branch, by its full reference name.
    Branch(String),
    /// What is checked out while no branch is.
    DetachedHead,
}

impl CompareSide {
    /// The side an entry of a branch list stands for.
    pub fn of(branch: &HistoryBranch) -> CompareSide {
        branch.reference.clone().map_or(CompareSide::DetachedHead, CompareSide::Branch)
    }

    fn is(&self, branch: &HistoryBranch) -> bool {
        match (self, &branch.reference) {
            (CompareSide::Branch(name), Some(reference)) => name == reference,
            (CompareSide::DetachedHead, None) => true,
            _ => false,
        }
    }

    /// The name the pickers show.
    pub fn name(&self) -> &str {
        match self {
            CompareSide::Branch(reference) => ["refs/heads/", "refs/remotes/"]
                .iter()
                .find_map(|prefix| reference.strip_prefix(prefix))
                .unwrap_or(reference),
            CompareSide::DetachedHead => "Detached HEAD",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CompareView {
    /// The commits only the first side has, and the files changed there since the split.
    #[default]
    Ahead,
    /// The same for the second side.
    Behind,
    /// Every file that differs between the two tips.
    Differences,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareEvent {
    /// The page opened or closed.
    PageChanged,
    /// The two sides were read: counts, or why there are none.
    Compared,
    CommitsApplied,
    FilesApplied,
    /// A read found the repository busy and kept what was shown.
    ReadBusy,
}

pub const COMPARE_PLACEHOLDER: &str = "Select a file to see its changes";
const CHOOSE: &str = "Choose a branch to compare with";
const COMPARING: &str = "Comparing branches…";
const CANCELLED: &str = "Comparing was cancelled";
/// (one side can be a detached HEAD)
const SAME_COMMIT: &str = "Both are at the same commit";
// A setting can hide a submodule that differs: no sentence says that nothing differs.
const NO_FILES: &str = "No changed files to show";
const NO_DIFFERENCES: &str = "No differences to show";
const ATTACHED: &str = "A branch is checked out now. Choose one to compare.";
const NO_COMMON: &str = "These branches have no common commit. See Differences.";
const UNCERTAIN: &str = "These branches split at several commits of the same date, so the files changed since then cannot \
                         be told. See Differences.";
const MERGED_BOTH_WAYS: &str = "The branches were merged into each other. The newest common commit is used.";
const UNCOMMITTED: &str = "Uncommitted changes are not included";
const SHALLOW: &str = "Only part of the history is here, so the numbers may be incomplete";

type Items = Arc<Vec<Arc<CommitItem>>>;
type Files = Arc<Vec<Arc<FileItem>>>;
/// The first and the second side.
type Sides = [Option<CompareSide>; 2];
/// The repository, and the two commits: `(one, two)`.
type PairKey = (PathBuf, String, String);
/// The repository, the tip, what it lacks, the page, and how much of the history was here.
type PageKey = (PathBuf, String, String, usize, Option<i64>);
/// The repository, the old side (none for a root commit), the new side, whether it is one commit's own list, and how often
/// the person had asked for everything anew (`asked`): a list that comes back after F5 is of the time before it.
type FilesKey = (PathBuf, Option<String>, String, bool, u64);

/// The part of a read that the person can cancel and the status row shows.
struct Read {
    operation: Option<OperationHandle>,
    by_person: bool,
    _task: Task<()>,
}

/// The token of one read's walk: cancelled with its operation, and when the read is dropped.
struct Walk {
    token: Cancel,
    _link: Option<Linked>,
}

impl Drop for Walk {
    fn drop(&mut self) {
        self.token.cancel();
    }
}

/// What the two sides were read by. While all of it is the same, a reading would find the same.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReadBy {
    /// HEAD and the references.
    stamp: (i64, i64),
    /// How much of the history is here.
    shallow: i64,
    /// What the status said is checked out: a refresh can know of a newer HEAD than the stamp was taken with.
    branch: Option<String>,
    head: Option<String>,
    sides: Sides,
}

/// What the worker found of the two sides.
struct Pair {
    by: ReadBy,
    branches: Vec<HistoryBranch>,
    /// The commits of the two sides, or the one that is gone. None without a second side.
    tips: Result<Option<(String, String)>, CompareSide>,
}

pub struct CompareWorkflow {
    busy_readings: BusyReadings,
    session: Option<Rc<WorkspaceSession>>,
    operations: Entity<OperationTracker>,
    comparison: Entity<ComparisonWorkflow>,
    commits_state: Entity<ViewState>,
    files_state: Entity<ViewState>,
    open: bool,
    /// The first and the second side.
    sides: Sides,
    /// The second side used last while this checkout has been open.
    last_second: Option<CompareSide>,
    branches: Arc<Vec<HistoryBranch>>,
    view: CompareView,
    /// The pair is new: its counts choose the view.
    choose_view: bool,
    found: Option<Arc<BranchComparison>>,
    /// The last pair that was read through.
    read_by: Option<ReadBy>,
    /// The part of `ReadBy` that `comparisons` and `pages` hold for.
    shallow: Option<i64>,
    /// Why there is no comparison, when a side is gone.
    gone: Option<String>,
    page_number: usize,
    commits: Items,
    selected_commit: Option<Arc<CommitItem>>,
    file_items: Files,
    visible_files: Files,
    selected_file: Option<Arc<FileItem>>,
    /// The path to select again when the files have been read.
    wanted_file: Option<String>,
    file_filter: String,
    summary: SharedString,
    files_summary: SharedString,
    comparisons: LruCache<PairKey, Arc<BranchComparison>>,
    pages: LruCache<PageKey, Items>,
    files: LruCache<FilesKey, Files>,
    pair_generation: u64,
    commits_generation: u64,
    files_generation: u64,
    pair_read: Option<Read>,
    commits_read: Option<Read>,
    files_read: Option<Read>,
    /// A list was not read (left, or the repository was busy): the next showing or refresh reads everything again.
    interrupted: bool,
    /// Read the lists again even if neither side moved.
    reread: bool,
    /// Read the files again even if neither side moved: F5, until they have been read.
    files_due: bool,
    /// How often F5 emptied the caches.
    asked: u64,
    /// A refresh came while the two sides were being read: they are looked at once more after it.
    refreshed: bool,
    /// F5 was pressed while the page was hidden.
    asked_while_hidden: bool,
    /// The person cancelled the reading of the two sides: only the person starts it again.
    stopped: bool,
}

impl EventEmitter<CompareEvent> for CompareWorkflow {}

impl CompareWorkflow {
    pub const PAGE_SIZE: usize = 200;
    pub const COMPARISON_CACHE_ENTRIES: usize = 16;
    pub const PAGE_CACHE_ENTRIES: usize = 16;
    pub const PAGE_CACHE_BYTES: i64 = 12 * 1024 * 1024;
    pub const FILE_LIST_CACHE_ENTRIES: usize = 16;
    pub const FILE_LIST_CACHE_BYTES: i64 = 48 * 1024 * 1024;

    pub(crate) fn new(
        operations: Entity<OperationTracker>,
        service: Arc<ComparisonService>,
        busy_readings: BusyReadings,
        cx: &mut Context<Self>,
    ) -> Self {
        CompareWorkflow {
            busy_readings,
            session: None,
            operations,
            comparison: cx.new(|cx| ComparisonWorkflow::new(service, "", cx)),
            commits_state: cx.new(|_| ViewState::new()),
            files_state: cx.new(|_| ViewState::new()),
            open: false,
            sides: [None, None],
            last_second: None,
            branches: Arc::default(),
            view: CompareView::Ahead,
            choose_view: true,
            found: None,
            read_by: None,
            shallow: None,
            gone: None,
            page_number: 0,
            commits: Arc::default(),
            selected_commit: None,
            file_items: Arc::default(),
            visible_files: Arc::default(),
            selected_file: None,
            wanted_file: None,
            file_filter: String::new(),
            summary: SharedString::default(),
            files_summary: SharedString::default(),
            comparisons: LruCache::new(Self::COMPARISON_CACHE_ENTRIES),
            pages: LruCache::with_limits(Self::PAGE_CACHE_ENTRIES, Self::PAGE_CACHE_BYTES, estimate_page),
            files: LruCache::with_limits(Self::FILE_LIST_CACHE_ENTRIES, Self::FILE_LIST_CACHE_BYTES, estimate_files),
            pair_generation: 0,
            commits_generation: 0,
            files_generation: 0,
            pair_read: None,
            commits_read: None,
            files_read: None,
            interrupted: false,
            reread: false,
            files_due: false,
            asked: 0,
            refreshed: false,
            asked_while_hidden: false,
            stopped: false,
        }
    }

    // ------------------------------------------------------------------ state for the views

    pub fn comparison(&self) -> &Entity<ComparisonWorkflow> {
        &self.comparison
    }

    pub fn commits_state(&self) -> &Entity<ViewState> {
        &self.commits_state
    }

    pub fn files_state(&self) -> &Entity<ViewState> {
        &self.files_state
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The first and the second side.
    pub fn sides(&self) -> &[Option<CompareSide>; 2] {
        &self.sides
    }

    /// The name of a side as the pickers show it; empty while none is chosen.
    pub fn side_name(&self, first: bool) -> String {
        let Some(side) = &self.sides[usize::from(!first)] else { return String::new() };
        let name = side.name();
        // A remote branch and a local one can have one name: the remote one is marked, as in History's list.
        let remote = matches!(side, CompareSide::Branch(reference) if reference.starts_with("refs/remotes/"));
        match remote && self.branches.iter().any(|branch| !branch.is_remote && branch.name == name) {
            true => format!("{name} (remote)"),
            false => name.to_string(),
        }
    }

    /// The list entry of a side; None while none is chosen, not read yet, or gone.
    pub fn side_branch(&self, first: bool) -> Option<&HistoryBranch> {
        let side = self.sides[usize::from(!first)].as_ref()?;
        self.branches.iter().find(|branch| side.is(branch))
    }

    /// The branches as they were read last: the same list until they are read again.
    pub fn branches(&self) -> &Arc<Vec<HistoryBranch>> {
        &self.branches
    }

    /// What a picker lists: every branch but the one on the other side.
    pub fn branches_for(&self, first: bool) -> Vec<HistoryBranch> {
        let other = self.sides[usize::from(first)].as_ref();
        self.branches.iter().filter(|branch| !other.is_some_and(|other| other.is(branch))).cloned().collect()
    }

    /// No second side is chosen, and there is none to choose by itself: the page asks for one.
    pub fn needs_second(&self) -> bool {
        self.open && self.sides[1].is_none() && self.pair_read.is_none()
    }

    pub fn view(&self) -> CompareView {
        self.view
    }

    /// The commits only the first side has, and only the second.
    pub fn counts(&self) -> Option<(usize, usize)> {
        self.found.as_ref().map(|found| (found.ahead, found.behind))
    }

    /// The words of a choice: "3 ahead", "9,999+ behind", "Differences".
    pub fn choice_label(&self, view: CompareView) -> String {
        let (word, count) = match view {
            CompareView::Ahead => ("ahead", self.counts().map(|counts| counts.0)),
            CompareView::Behind => ("behind", self.counts().map(|counts| counts.1)),
            CompareView::Differences => return "Differences".to_string(),
        };
        match count {
            None => capitalized(word),
            Some(count) if count >= 10_000 => format!("9,999+ {word}"),
            Some(count) => format!("{} {word}", group(count)),
        }
    }

    /// Without a number while it is not known; empty without a second side.
    pub fn choice_tooltip(&self, view: CompareView) -> String {
        let (one, two) = (self.side_name(true), self.side_name(false));
        if two.is_empty() {
            return String::new();
        }
        let commits = |count: Option<usize>| count.map_or_else(|| "Commits".to_string(), commits_text);
        let counts = self.counts();
        match view {
            CompareView::Ahead => {
                format!("{} on {one} that {two} does not have", commits(counts.map(|counts| counts.0)))
            }
            CompareView::Behind => {
                format!("{} on {two} that {one} does not have", commits(counts.map(|counts| counts.1)))
            }
            CompareView::Differences => format!("Every file that differs between {two} and {one} now"),
        }
    }

    /// The line under the choice.
    pub fn summary(&self) -> &SharedString {
        &self.summary
    }

    pub fn commits(&self) -> &Items {
        &self.commits
    }

    /// Differences has no commit list.
    pub fn shows_commits(&self) -> bool {
        self.view != CompareView::Differences
    }

    pub fn selected_commit(&self) -> Option<&Arc<CommitItem>> {
        self.selected_commit.as_ref()
    }

    /// The commits of the view.
    fn total(&self) -> usize {
        match (&self.found, self.view) {
            (Some(found), CompareView::Ahead) => found.ahead,
            (Some(found), CompareView::Behind) => found.behind,
            _ => 0,
        }
    }

    pub fn page_number(&self) -> usize {
        self.page_number
    }

    /// "1–200 of 1,234"; empty without commits.
    pub fn pager_text(&self) -> String {
        if self.commits.is_empty() {
            return String::new();
        }
        let first = self.page_number * Self::PAGE_SIZE + 1;
        let last = first + self.commits.len() - 1;
        format!("{}–{} of {}", group(first), group(last), group(self.total()))
    }

    pub fn can_go_newer(&self) -> bool {
        self.page_number > 0 && self.commits_read.is_none()
    }

    pub fn can_go_older(&self) -> bool {
        (self.page_number + 1) * Self::PAGE_SIZE < self.total() && self.commits_read.is_none()
    }

    pub fn files(&self) -> &Files {
        &self.file_items
    }

    pub fn visible_files(&self) -> &Files {
        &self.visible_files
    }

    pub fn selected_file(&self) -> Option<&Arc<FileItem>> {
        self.selected_file.as_ref()
    }

    pub fn file_filter(&self) -> &str {
        &self.file_filter
    }

    pub fn can_filter_files(&self) -> bool {
        !self.file_items.is_empty()
    }

    /// The header of the files.
    pub fn files_summary(&self) -> &SharedString {
        &self.files_summary
    }

    /// The header, and where the two sides have several common commits, which one counts.
    pub fn files_summary_tooltip(&self) -> String {
        let several = self.found.as_ref().is_some_and(|found| matches!(found.base, CommonCommit::Newest(_)));
        if several && self.shows_commits() && self.selected_commit.is_none() {
            format!("{}\n{MERGED_BOTH_WAYS}", self.files_summary)
        } else {
            self.files_summary.to_string()
        }
    }

    /// The lines under the lists: a shallow history, and uncommitted changes of a checked-out side.
    pub fn notes(&self) -> Vec<&'static str> {
        let mut notes = Vec::new();
        if self.found.as_ref().is_some_and(|found| found.is_shallow) {
            notes.push(SHALLOW);
        }
        let checked_out = |first: bool| self.side_branch(first).is_some_and(|branch| branch.is_current);
        if (checked_out(true) || checked_out(false))
            && self.session.as_ref().is_some_and(|session| !session.status.changes.is_empty())
        {
            notes.push(UNCOMMITTED);
        }
        notes
    }

    /// No read of the page is in flight (the comparison's own reads are not counted).
    pub fn is_idle(&self) -> bool {
        self.pair_read.is_none() && self.commits_read.is_none() && self.files_read.is_none()
    }

    // ------------------------------------------------------------------ opening, leaving

    /// A checkout opened or closed (None): for another one the page closes and nothing of the previous one stays.
    pub fn opened(&mut self, session: Option<Rc<WorkspaceSession>>, cx: &mut Context<Self>) {
        let same = match (&self.session, &session) {
            (Some(old), Some(new)) => old.location.git_directory == new.location.git_directory,
            _ => false,
        };
        if !same {
            self.close(cx);
            self.last_second = None;
            self.asked_while_hidden = false;
            self.shallow = None;
            self.branches = Arc::default();
            self.comparisons.clear();
            self.pages.clear();
            self.files.clear();
        }
        self.session = session;
    }

    /// Opens the page with the checked-out branch and `two`. Without one: the second side used last, else `main`, else
    /// `master`.
    pub fn open(&mut self, two: Option<CompareSide>, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        if session.status.head.is_none() {
            return;
        }
        let one = match &session.status.branch {
            Some(branch) => CompareSide::Branch(format!("refs/heads/{branch}")),
            None => CompareSide::DetachedHead,
        };
        let two = two.filter(|two| *two != one);
        let was_open = self.open;
        self.open = true;
        self.reset_pair(cx);
        self.sides = [Some(one), two];
        if !was_open {
            cx.emit(CompareEvent::PageChanged);
        }
        self.read_pair(true, cx);
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        self.reset_pair(cx);
        self.sides = [None, None];
        let hint = self.hint();
        self.comparison.update(cx, |comparison, cx| comparison.clear(hint, cx));
        cx.emit(CompareEvent::PageChanged);
        cx.notify();
    }

    /// Esc, Backspace, Alt+Left or the back button: from one commit to all files, from all files out of the page.
    pub fn back(&mut self, cx: &mut Context<Self>) {
        if self.selected_commit.is_some() {
            self.select_commit(None, cx);
        } else {
            self.close(cx);
        }
    }

    /// The page is shown (again), or the checkout was refreshed: `by_person` for F5. A closed page only keeps the
    /// session.
    pub fn enter(&mut self, session: Rc<WorkspaceSession>, by_person: bool, cx: &mut Context<Self>) {
        self.session = Some(session);
        let by_person = by_person || std::mem::take(&mut self.asked_while_hidden);
        if by_person {
            // Two settings can change a list of two commits: `diff.renameLimit` and `.gitmodules`. How two commits stand
            // to each other can change while both stay: a fetch that brings more of the history, a replaced commit.
            self.asked += 1;
            self.files.clear();
            self.comparisons.clear();
            self.pages.clear();
        }
        if !self.open {
            return;
        }
        cx.notify();
        let interrupted = std::mem::take(&mut self.interrupted);
        if by_person || interrupted {
            self.read_by = None;
            self.files_due = true;
            self.reread |= interrupted;
        }
        match &self.pair_read {
            // (in a large repository that takes longer than from one refresh to the next)
            Some(_) if !by_person => self.refreshed = true,
            None if self.stopped && !by_person => {}
            read => {
                let by_person = read.as_ref().is_some_and(|read| read.by_person);
                self.read_pair(by_person, cx);
            }
        }
        if let Some(file) = self.selected_file.clone() {
            self.show_file(&file, cx);
        }
    }

    /// As `enter`, while the Changes tab is shown.
    pub fn refreshed_while_hidden(&mut self, session: Rc<WorkspaceSession>, by_person: bool) {
        self.session = Some(session);
        self.asked_while_hidden |= by_person;
    }

    /// The page is hidden (the Changes tab): reads end, the comparison is suspended.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        if !self.is_idle() {
            self.interrupted = true;
            self.end_reads(true, cx);
            self.commits_state.update(cx, |state, cx| state.show_content(cx));
            self.files_state.update(cx, |state, cx| state.show_content(cx));
        }
        let hint = self.hint();
        self.comparison.update(cx, |comparison, cx| comparison.suspend(hint, cx));
    }

    // ------------------------------------------------------------------ what the person chooses

    pub fn set_side(&mut self, first: bool, side: CompareSide, cx: &mut Context<Self>) {
        let at = usize::from(!first);
        if !self.open || self.sides[at].as_ref() == Some(&side) || self.sides[1 - at].as_ref() == Some(&side) {
            return;
        }
        let mut sides = self.sides.clone();
        sides[at] = Some(side);
        self.reset_pair(cx);
        self.sides = sides;
        self.read_pair(true, cx);
    }

    /// Exchanges the sides, and "ahead" with "behind". The counts and both lists since the split are known already.
    pub fn swap(&mut self, cx: &mut Context<Self>) {
        if !self.open || self.sides[1].is_none() {
            return;
        }
        self.sides.swap(0, 1);
        self.last_second = self.sides[1].clone();
        let view = match self.view {
            CompareView::Ahead => CompareView::Behind,
            CompareView::Behind => CompareView::Ahead,
            CompareView::Differences => CompareView::Differences,
        };
        let Some(found) = self.found.clone() else {
            // (still being read: read it for the new order)
            if !self.choose_view {
                self.view = view;
            }
            self.read_by = None;
            self.read_pair(true, cx);
            return;
        };
        self.view = view;
        let mirrored = Arc::new(mirrored(&found));
        self.found = Some(mirrored);
        if let Some(by) = &mut self.read_by {
            by.sides = self.sides.clone();
        }
        // Only the two tips against each other turn round.
        if view == CompareView::Differences {
            self.wanted_file = self.selected_file.as_ref().map(|file| file.path.clone());
            self.clear_files(cx);
            self.read_files(true, cx);
        } else {
            self.update_texts(cx);
        }
        // (a reading of the old order is on its way: it must not put the sides back)
        if self.pair_read.is_some() {
            self.read_by = None;
            self.read_pair(false, cx);
        }
        cx.emit(CompareEvent::Compared);
        cx.notify();
    }

    pub fn set_view(&mut self, view: CompareView, cx: &mut Context<Self>) {
        self.choose_view = false;
        if !self.open || self.view == view {
            return;
        }
        self.view = view;
        self.page_number = 0;
        self.selected_commit = None;
        self.wanted_file = None;
        self.file_filter.clear();
        self.clear_commits(cx);
        self.clear_files(cx);
        cx.notify();
        if self.found.is_some() {
            self.read_commits(true, cx);
            self.read_files(true, cx);
        }
    }

    pub fn newer_page(&mut self, cx: &mut Context<Self>) {
        if self.can_go_newer() {
            self.turn_page(self.page_number - 1, cx);
        }
    }

    pub fn older_page(&mut self, cx: &mut Context<Self>) {
        if self.can_go_older() {
            self.turn_page(self.page_number + 1, cx);
        }
    }

    fn turn_page(&mut self, number: usize, cx: &mut Context<Self>) {
        self.page_number = number;
        // (the selected commit is not on the other page)
        self.select_commit(None, cx);
        self.clear_commits(cx);
        cx.notify();
        self.read_commits(true, cx);
    }

    /// Narrows the files to one commit; None shows the view's files again.
    pub fn select_commit(&mut self, commit: Option<Arc<CommitItem>>, cx: &mut Context<Self>) {
        let same =
            commit.as_ref().map(|item| &item.commit.id) == self.selected_commit.as_ref().map(|item| &item.commit.id);
        self.selected_commit = commit;
        cx.notify();
        if same {
            return;
        }
        self.wanted_file = None;
        self.file_filter.clear();
        self.clear_files(cx);
        self.read_files(true, cx);
    }

    pub fn select_file(&mut self, file: Option<Arc<FileItem>>, cx: &mut Context<Self>) {
        self.selected_file = file.clone();
        cx.notify();
        match file {
            None => {
                let hint = self.hint();
                self.comparison.update(cx, |comparison, cx| comparison.clear(hint, cx))
            }
            Some(file) => self.show_file(&file, cx),
        }
    }

    pub fn set_file_filter(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.file_filter != text {
            self.file_filter = text.to_string();
            cx.notify();
            self.apply_filter(cx);
        }
    }

    // ------------------------------------------------------------------ comparison of one file

    /// The old and the new commit of the files that are listed; None where there are none to tell.
    fn ends(&self) -> Option<(Option<String>, String)> {
        if let Some(item) = &self.selected_commit {
            return Some((item.first_parent().map(str::to_string), item.commit.id.clone()));
        }
        let found = self.found.as_ref()?;
        let base = match &found.base {
            CommonCommit::One(id) | CommonCommit::Newest(id) => Some(id.clone()),
            CommonCommit::None | CommonCommit::Uncertain => None,
        };
        match self.view {
            CompareView::Ahead => Some((Some(base?), found.one.clone())),
            CompareView::Behind => Some((Some(base?), found.two.clone())),
            CompareView::Differences => Some((Some(found.two.clone()), found.one.clone())),
        }
    }

    pub fn request_for(&self, file: &FileItem) -> Option<DiffRequest> {
        let session = self.session.as_ref()?;
        let (parent, commit) = self.ends()?;
        Some(DiffRequest {
            directory: session.location.command_directory().clone(),
            path: file.path.clone(),
            old_path: file.old_path.clone(),
            kind: DiffKind::Commit,
            commit: Some(commit),
            parent,
            ignore_whitespace: false,
            full_context: false,
        })
    }

    fn show_file(&mut self, file: &FileItem, cx: &mut Context<Self>) {
        let (Some(session), Some(request)) = (self.session.clone(), self.request_for(file)) else { return };
        let head = session.status.head.clone();
        self.comparison.update(cx, |comparison, cx| {
            comparison.show(session.git.clone(), session.location.clone(), request, head, None, cx)
        });
    }

    // ------------------------------------------------------------------ the pair

    /// Forgets what was shown of the two sides; the sides themselves stay with the caller.
    fn reset_pair(&mut self, cx: &mut Context<Self>) {
        self.end_reads(false, cx);
        self.interrupted = false;
        self.reread = false;
        self.files_due = false;
        self.stopped = false;
        self.choose_view = true;
        self.view = CompareView::Ahead;
        self.found = None;
        self.read_by = None;
        self.gone = None;
        self.page_number = 0;
        self.selected_commit = None;
        self.wanted_file = None;
        self.file_filter.clear();
        self.summary = SharedString::default();
        self.clear_commits(cx);
        self.clear_files(cx);
        self.commits_state.update(cx, |state, cx| state.show_content(cx));
        self.files_state.update(cx, |state, cx| state.show_content(cx));
        cx.notify();
    }

    fn clear_commits(&mut self, cx: &mut Context<Self>) {
        self.commits_generation += 1;
        if let Some(read) = self.commits_read.take() {
            self.end(read.operation, false, cx);
        }
        self.commits = Arc::default();
    }

    fn clear_files(&mut self, cx: &mut Context<Self>) {
        self.files_generation += 1;
        if let Some(read) = self.files_read.take() {
            self.end(read.operation, false, cx);
        }
        self.file_items = Arc::default();
        self.visible_files = Arc::default();
        self.selected_file = None;
        self.files_summary = SharedString::default();
        let hint = self.hint();
        self.comparison.update(cx, |comparison, cx| comparison.clear(hint, cx));
    }

    /// Reads the two sides. Where everything they were read by is as it was, only the files are read again, and only if
    /// they are due.
    fn read_pair(&mut self, by_person: bool, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        self.stopped = false;
        self.refreshed = false;
        self.pair_generation += 1;
        let generation = self.pair_generation;
        if let Some(read) = self.pair_read.take() {
            self.end(read.operation, false, cx);
        }
        // (nothing has been read yet: neither the numbers, nor that a side is gone or missing)
        let waiting = self.found.is_none() && self.gone.is_none() && self.read_by.is_none();
        if waiting {
            self.show_both(cx, |state, cx| state.show_loading(COMPARING, cx));
        }
        // (while the page shows nothing else, the person can always cancel it)
        let by_person = by_person || waiting;
        let (operation, walk) = self.start(COMPARING, by_person, cx);
        let cancel = walk.token.clone();
        let person = operation.as_ref().map(|operation| operation.cancel().clone());
        let (git, location) = (session.git.clone(), session.location.clone());
        let status = session.status.clone();
        let sides = self.sides.clone();
        let last_second = self.last_second.clone();
        let known = self.read_by.clone();
        let seam = self.busy_readings.clone();
        let task = cx.spawn(async move |this, cx| {
            let _walk = walk;
            let read = cx.background_spawn(crate::threading::guarded_read({
                let (git, location) = (git.clone(), location.clone());
                async move {
                    seam.check("compare")?;
                    let stamp = git.read_repository_stamp(&location);
                    let mut by = ReadBy {
                        stamp: (stamp.head, stamp.references),
                        shallow: stamp.shallow,
                        branch: status.branch.clone(),
                        head: status.head.clone(),
                        sides,
                    };
                    if known.as_ref() == Some(&by) {
                        return anyhow::Ok(None);
                    }
                    let branches = branch_list(&status, &location, git.list_branch_tips(&location)?);
                    let sides = &mut by.sides;
                    as_listed(sides, &branches, &status, location.is_bare);
                    if sides[1].is_none() {
                        sides[1] = second_side(&branches, sides[0].as_ref(), last_second.as_ref());
                    }
                    let tip = |side: &CompareSide| {
                        let found = branches.iter().find(|branch| side.is(branch));
                        found.map(|branch| branch.tip.clone()).ok_or_else(|| side.clone())
                    };
                    let tips = match &*sides {
                        [Some(one), Some(two)] => tip(one).and_then(|one| Ok(Some((one, tip(two)?)))),
                        [Some(one), None] => tip(one).map(|_| None),
                        _ => Ok(None),
                    };
                    Ok(Some(Pair { by, branches, tips }))
                }
            }));
            let outcome = unless_cancelled(read, person.clone()).await;
            // The counts, from the cache or on a worker.
            let outcome = match outcome {
                Some(Ok(Some(pair))) => match &pair.tips {
                    Ok(Some((one, two))) => {
                        let key = (location.common_directory.clone(), one.clone(), two.clone());
                        let shallow = pair.by.shallow;
                        let cached = this.update(cx, |this, _| {
                            this.forget_if_more_is_here(shallow);
                            this.comparisons.try_get(&key)
                        });
                        let cached = cached.ok().flatten();
                        match cached {
                            Some(found) => Some(Ok(Some((pair, Some(found))))),
                            None => {
                                let (one, two) = (one.clone(), two.clone());
                                let count = cx.background_spawn(crate::threading::guarded_read(async move {
                                    git.compare_commits(&location, &one, &two, &cancel)
                                }));
                                unless_cancelled(count, person)
                                    .await
                                    .map(|found| found.map(|found| Some((pair, Some(Arc::new(found))))))
                            }
                        }
                    }
                    _ => Some(Ok(Some((pair, None)))),
                },
                Some(Ok(None)) => Some(Ok(None)),
                Some(Err(error)) => Some(Err(error)),
                None => None,
            };
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if generation != this.pair_generation {
                    return;
                }
                let operation = this.pair_read.take().and_then(|read| read.operation);
                let refreshed = std::mem::take(&mut this.refreshed) && outcome.is_some();
                match outcome {
                    None => {
                        this.end(operation, true, cx);
                        this.pair_cancelled(cx);
                    }
                    Some(Err(error)) => this.pair_failed(operation, &error, cx),
                    Some(Ok(None)) => {
                        this.end(operation, false, cx);
                        this.read_due_files(cx);
                    }
                    Some(Ok(Some((pair, found)))) => {
                        this.end(operation, false, cx);
                        this.apply_pair(pair, found, cx);
                    }
                }
                if refreshed {
                    this.read_pair(false, cx);
                }
                cx.notify();
            })
            .ok();
        });
        self.pair_read = Some(Read { operation, by_person, _task: task });
        cx.notify();
    }

    /// More of the history was fetched (or cut off): what two commits lack and the pages are not what they were. (A page
    /// that is on its way meanwhile is kept under the state it was asked in.)
    fn forget_if_more_is_here(&mut self, shallow: i64) {
        if self.shallow.replace(shallow).is_some_and(|before| before != shallow) {
            self.comparisons.clear();
            self.pages.clear();
            self.reread = true;
        }
    }

    /// The files, if they are due although neither side moved.
    fn read_due_files(&mut self, cx: &mut Context<Self>) {
        if self.files_due && self.found.is_some() {
            self.wanted_file = self.selected_file.as_ref().map(|file| file.path.clone());
            self.read_files(false, cx);
        }
    }

    fn apply_pair(&mut self, pair: Pair, found: Option<Arc<BranchComparison>>, cx: &mut Context<Self>) {
        let ends = self.ends();
        self.branches = Arc::new(pair.branches);
        self.sides = pair.by.sides.clone();
        self.read_by = Some(pair.by);
        let previous = self.found.take();
        self.gone = None;
        let Some(found) = found else {
            self.selected_commit = None;
            self.summary = SharedString::default();
            self.clear_commits(cx);
            self.clear_files(cx);
            let message = match pair.tips {
                Err(side) => {
                    let message = match &side {
                        CompareSide::DetachedHead => ATTACHED.to_string(),
                        _ => format!("The branch {} no longer exists. Choose another one.", side.name()),
                    };
                    self.gone = Some(message.clone());
                    message
                }
                Ok(_) => CHOOSE.to_string(),
            };
            self.show_both(cx, move |state, cx| state.show_empty(message.clone(), None, None, cx));
            cx.emit(CompareEvent::Compared);
            return;
        };
        self.last_second = self.sides[1].clone();
        let repository = self.session.as_ref().map(|session| session.location.common_directory.clone());
        if let Some(repository) = repository {
            self.comparisons.set((repository.clone(), found.one.clone(), found.two.clone()), found.clone());
            self.comparisons.set((repository, found.two.clone(), found.one.clone()), Arc::new(mirrored(&found)));
        }
        let unchanged = !std::mem::take(&mut self.reread) && previous.as_ref() == Some(&found);
        self.found = Some(found.clone());
        if std::mem::take(&mut self.choose_view) {
            let common = found.base != CommonCommit::None;
            self.view = match (found.ahead, found.behind) {
                (ahead, _) if common && ahead > 0 => CompareView::Ahead,
                (_, behind) if common && behind > 0 => CompareView::Behind,
                _ => CompareView::Differences,
            };
        }
        cx.emit(CompareEvent::Compared);
        if unchanged {
            self.update_texts(cx);
            self.read_due_files(cx);
            return;
        }
        // A side moved (or this is the first read): both lists are read anew, and what was selected stays if listed.
        if self.page_number * Self::PAGE_SIZE >= self.total() {
            self.page_number = 0;
        }
        self.wanted_file = self.selected_file.as_ref().map(|file| file.path.clone());
        self.clear_commits(cx);
        // (the other side moved: the files since the split are often the same ones)
        if ends != self.ends() {
            self.clear_files(cx);
        }
        self.read_commits(false, cx);
        self.read_files(false, cx);
    }

    fn pair_cancelled(&mut self, cx: &mut Context<Self>) {
        if self.found.is_some() {
            return;
        }
        self.stopped = true;
        self.read_by = None;
        let again = self.again(cx, |this, cx| this.read_pair(true, cx));
        self.show_both(cx, move |state, cx| {
            state.show_empty(CANCELLED, Some("Try again".into()), Some(again.clone()), cx)
        });
    }

    fn pair_failed(&mut self, operation: Option<OperationHandle>, error: &anyhow::Error, cx: &mut Context<Self>) {
        let again = self.again(cx, |this, cx| this.read_pair(true, cx));
        if sgd_core::busy(error).is_some() {
            // What is shown stays; with nothing shown, it says so.
            self.end(operation, false, cx);
            if self.found.is_none() {
                // (the next reading says again what this sentence covers)
                self.read_by = None;
                self.show_both(cx, move |state, cx| {
                    state.show_empty(BUSY_IN_SHORT, Some("Try again".into()), Some(again.clone()), cx)
                });
            }
            cx.emit(CompareEvent::ReadBusy);
            return;
        }
        let reason = OperationError::from_error(error, None).summary;
        let message = format!("Unable to compare these branches. {reason}");
        self.found = None;
        self.read_by = None;
        self.selected_commit = None;
        self.summary = SharedString::default();
        self.clear_commits(cx);
        self.clear_files(cx);
        self.show_both(cx, move |state, cx| {
            state.show_error(message.clone(), Some("Try again".into()), Some(again.clone()), cx)
        });
        if let Some(operation) = operation {
            self.operations.update(cx, |tracker, cx| tracker.fail_with(operation.id(), error, cx));
        }
    }

    // ------------------------------------------------------------------ commits

    fn read_commits(&mut self, by_person: bool, cx: &mut Context<Self>) {
        self.update_texts(cx);
        let (Some(session), Some(found)) = (self.session.clone(), self.found.clone()) else { return };
        let (tip, without, total) = match self.view {
            CompareView::Ahead => (found.one.clone(), found.two.clone(), found.ahead),
            CompareView::Behind => (found.two.clone(), found.one.clone(), found.behind),
            CompareView::Differences => return,
        };
        self.clear_commits(cx);
        if total == 0 {
            self.apply_commits(Arc::default(), cx);
            return;
        }
        let number = self.page_number;
        let key = (session.location.common_directory.clone(), tip.clone(), without.clone(), number, self.shallow);
        if let Some(cached) = self.pages.try_get(&key) {
            self.apply_commits(cached, cx);
            return;
        }
        let generation = self.commits_generation;
        self.commits_state.update(cx, |state, cx| state.show_loading(COMPARING, cx));
        let (operation, walk) = self.start(COMPARING, by_person, cx);
        let cancel = walk.token.clone();
        let person = operation.as_ref().map(|operation| operation.cancel().clone());
        let (git, location) = (session.git.clone(), session.location.clone());
        let seam = self.busy_readings.clone();
        let now = Utc::now();
        let task = cx.spawn(async move |this, cx| {
            let _walk = walk;
            let read = cx.background_spawn(crate::threading::guarded_read(async move {
                seam.check("compare-commits")?;
                let page =
                    git.list_commits_without(&location, &tip, &without, number, Self::PAGE_SIZE, total, &cancel)?;
                let items = page.items.into_iter().map(|commit| Arc::new(CommitItem::new(commit, now)));
                anyhow::Ok(Arc::new(items.collect::<Vec<_>>()))
            }));
            let outcome = unless_cancelled(read, person).await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if generation != this.commits_generation {
                    return;
                }
                let operation = this.commits_read.take().and_then(|read| read.operation);
                match outcome {
                    Some(Ok(items)) => {
                        this.end(operation, false, cx);
                        this.pages.set(key, items.clone());
                        this.apply_commits(items, cx);
                    }
                    failed => {
                        let error = failed.and_then(Result::err);
                        let again = this.again(cx, |this, cx| {
                            this.read_commits(true, cx);
                        });
                        let state = this.commits_state.clone();
                        this.list_failed(operation, error.as_ref(), "Unable to read the commits.", &state, again, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.commits_read = Some(Read { operation, by_person, _task: task });
        cx.notify();
    }

    fn apply_commits(&mut self, items: Items, cx: &mut Context<Self>) {
        self.commits = items;
        self.update_texts(cx);
        if let Some(selected) = self.selected_commit.clone() {
            match self.commits.iter().find(|item| item.commit.id == selected.commit.id) {
                Some(same) => self.selected_commit = Some(same.clone()),
                None => self.select_commit(None, cx),
            }
        }
        match self.commits.is_empty() {
            true => {
                let found = self.found.clone();
                let message = match (&found, self.view) {
                    (Some(found), _) if found.one == found.two => SAME_COMMIT.to_string(),
                    (_, CompareView::Ahead) => {
                        format!("{} has every commit of {}", self.side_name(false), self.side_name(true))
                    }
                    _ => format!("{} has every commit of {}", self.side_name(true), self.side_name(false)),
                };
                self.commits_state.update(cx, |state, cx| state.show_empty(message, None, None, cx));
            }
            false => self.commits_state.update(cx, |state, cx| state.show_content(cx)),
        }
        cx.emit(CompareEvent::CommitsApplied);
        cx.notify();
    }

    // ------------------------------------------------------------------ files

    fn read_files(&mut self, by_person: bool, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        let Some(found) = self.found.clone() else { return };
        self.files_generation += 1;
        self.files_due = false;
        if let Some(read) = self.files_read.take() {
            self.end(read.operation, false, cx);
        }
        let Some((from, to)) = self.ends() else {
            self.clear_files(cx);
            let message = if found.base == CommonCommit::None { NO_COMMON } else { UNCERTAIN };
            self.files_state.update(cx, |state, cx| state.show_empty(message, None, None, cx));
            cx.notify();
            return;
        };
        let one_commit = self.selected_commit.is_some();
        let key = (session.location.common_directory.clone(), from.clone(), to.clone(), one_commit, self.asked);
        if let Some(cached) = self.files.try_get(&key) {
            self.apply_files(cached, cx);
            return;
        }
        let generation = self.files_generation;
        // (a refresh keeps the rows until the new ones are there)
        if self.file_items.is_empty() {
            self.files_state.update(cx, |state, cx| state.show_loading("Reading files…", cx));
        }
        let (operation, walk) = self.start("Reading files…", by_person, cx);
        let cancel = walk.token.clone();
        let person = operation.as_ref().map(|operation| operation.cancel().clone());
        let (git, location) = (session.git.clone(), session.location.clone());
        let seam = self.busy_readings.clone();
        let listed = self.file_items.clone();
        let task = cx.spawn(async move |this, cx| {
            let _walk = walk;
            let read = cx.background_spawn(crate::threading::guarded_read(async move {
                seam.check("compare-files")?;
                let (files, may_be_kept) = match (one_commit, from) {
                    (false, Some(from)) => git.changed_files_to_keep(&location, &from, &to, &cancel)?,
                    (_, from) => git.commit_files_to_keep(&location, &to, from.as_deref())?,
                };
                let items: Vec<_> = files.iter().map(|file| Arc::new(FileItem::from_commit_file(file))).collect();
                // (the same files are the same list: the views keep their place in it)
                let items = if *listed == items { listed } else { Arc::new(items) };
                anyhow::Ok((items, may_be_kept))
            }));
            let outcome = unless_cancelled(read, person).await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if generation != this.files_generation {
                    return;
                }
                let operation = this.files_read.take().and_then(|read| read.operation);
                match outcome {
                    Some(Ok((items, may_be_kept))) => {
                        this.end(operation, false, cx);
                        if may_be_kept {
                            this.files.set(key, items.clone());
                        }
                        this.apply_files(items, cx);
                    }
                    failed => {
                        let error = failed.and_then(Result::err);
                        if error.as_ref().is_some_and(|error| sgd_core::busy(error).is_some()) {
                            // (read again with the next refresh; what is listed stays)
                            this.files_due = true;
                            if !this.file_items.is_empty() {
                                this.end(operation, false, cx);
                                cx.emit(CompareEvent::ReadBusy);
                                cx.notify();
                                return;
                            }
                        } else {
                            this.clear_files(cx);
                        }
                        let again = this.again(cx, |this, cx| this.read_files(true, cx));
                        let state = this.files_state.clone();
                        this.list_failed(operation, error.as_ref(), "Unable to read the files.", &state, again, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.files_read = Some(Read { operation, by_person, _task: task });
        cx.notify();
    }

    fn apply_files(&mut self, items: Files, cx: &mut Context<Self>) {
        let wanted = self.wanted_file.take().or_else(|| self.selected_file.as_ref().map(|file| file.path.clone()));
        if !items.is_empty() && Arc::ptr_eq(&items, &self.file_items) {
            self.update_texts(cx);
            return;
        }
        self.file_items = items;
        self.selected_file = None;
        self.visible_files = Arc::default();
        self.apply_filter(cx);
        if self.file_items.is_empty() {
            let found = self.found.as_ref();
            let message = match found {
                _ if self.selected_commit.is_some() => NOTHING_IN_COMMIT,
                Some(found) if found.one == found.two => SAME_COMMIT,
                _ if self.view == CompareView::Differences => NO_DIFFERENCES,
                _ => NO_FILES,
            };
            self.files_state.update(cx, |state, cx| state.show_empty(message, None, None, cx));
        }
        cx.emit(CompareEvent::FilesApplied);
        let again = wanted.and_then(|path| self.visible_files.iter().find(|file| file.path == path).cloned());
        let first = again.or_else(|| self.visible_files.first().cloned());
        self.select_file(first, cx);
        cx.notify();
    }

    /// What the comparison says while no file is shown: nothing when the list has none to select, the list says why.
    fn hint(&self) -> &'static str {
        if self.visible_files.is_empty() { "" } else { COMPARE_PLACEHOLDER }
    }

    fn apply_filter(&mut self, cx: &mut Context<Self>) {
        let filter = self.file_filter.trim().to_lowercase();
        self.visible_files = if filter.is_empty() {
            self.file_items.clone()
        } else {
            let matches = |file: &&Arc<FileItem>| {
                file.path.to_lowercase().contains(&filter)
                    || file.old_path.as_ref().is_some_and(|old| old.to_lowercase().contains(&filter))
            };
            Arc::new(self.file_items.iter().filter(matches).cloned().collect())
        };
        if !self.file_items.is_empty() {
            if self.visible_files.is_empty() {
                let message = format!("No changed file matches “{}”", self.file_filter.trim());
                self.files_state.update(cx, |state, cx| state.show_empty(message, None, None, cx));
            } else {
                self.files_state.update(cx, |state, cx| state.show_content(cx));
            }
        }
        self.update_files_summary();
        if let Some(selected) = &self.selected_file
            && !self.visible_files.iter().any(|file| Arc::ptr_eq(file, selected))
        {
            self.selected_file = None;
            let hint = self.hint();
            self.comparison.update(cx, |comparison, cx| comparison.clear(hint, cx));
        }
        cx.notify();
    }

    fn update_files_summary(&mut self) {
        let (total, shown) = (self.file_items.len(), self.visible_files.len());
        let files = |count: usize| if count == 1 { "1 file".to_string() } else { format!("{} files", group(count)) };
        let text = if shown != total {
            format!("{} of {}", group(shown), files(total))
        } else if let Some(item) = &self.selected_commit {
            match total {
                0 => format!("{} · {NO_FILES_IN_COMMIT}", item.short_id),
                1 => format!("{} · 1 changed file", item.short_id),
                _ => format!("{} · {} changed files", item.short_id, group(total)),
            }
        } else if total == 0 {
            // (the list says it)
            String::new()
        } else {
            let (one, two) = (self.side_name(true), self.side_name(false));
            match self.view {
                CompareView::Ahead => format!("{} changed on {one} since it split from {two}", files(total)),
                CompareView::Behind => format!("{} changed on {two} since it split from {one}", files(total)),
                CompareView::Differences => {
                    format!("{} {}", files(total), if total == 1 { "differs" } else { "differ" })
                }
            }
        };
        self.files_summary = text.into();
    }

    /// The line under the choice.
    fn update_texts(&mut self, cx: &mut Context<Self>) {
        let (one, two) = (self.side_name(true).to_string(), self.side_name(false).to_string());
        self.summary = match (&self.found, self.view) {
            (None, _) => SharedString::default(),
            (Some(found), CompareView::Ahead) => {
                format!("{} that {two} does not have", commits_text(found.ahead)).into()
            }
            (Some(found), CompareView::Behind) => {
                format!("{} that {one} does not have", commits_text(found.behind)).into()
            }
            (Some(_), CompareView::Differences) => format!("From {two} to {one}: green is what {one} has").into(),
        };
        if !self.file_items.is_empty() {
            self.update_files_summary();
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ operations and states

    /// An operation of the status row, and the token of the walk.
    fn start(
        &mut self,
        text: &'static str,
        by_person: bool,
        cx: &mut Context<Self>,
    ) -> (Option<OperationHandle>, Walk) {
        let options = if by_person { OperationOptions::READ } else { OperationOptions::BACKGROUND_READ };
        let operation = self.operations.update(cx, |tracker, cx| tracker.start(text, options, cx)).ok();
        let link = operation.as_ref().map(|operation| operation.cancel().child());
        let token = link.as_ref().map_or_else(Cancel::new, |link| link.token().clone());
        (operation, Walk { token, _link: link })
    }

    fn end(&mut self, operation: Option<OperationHandle>, cancelled: bool, cx: &mut Context<Self>) {
        let Some(operation) = operation else { return };
        self.operations.update(cx, |tracker, cx| {
            if cancelled {
                tracker.cancelled(operation.id(), cx);
            } else {
                tracker.complete(operation.id(), None, Vec::new(), cx);
            }
        });
    }

    fn end_reads(&mut self, cancelled: bool, cx: &mut Context<Self>) {
        self.pair_generation += 1;
        self.commits_generation += 1;
        self.files_generation += 1;
        for read in [self.pair_read.take(), self.commits_read.take(), self.files_read.take()].into_iter().flatten() {
            self.end(read.operation, cancelled, cx);
        }
    }

    /// A list of commits or files was not read: cancelled (no error), busy, or failed.
    fn list_failed(
        &mut self,
        operation: Option<OperationHandle>,
        error: Option<&anyhow::Error>,
        what: &str,
        state: &Entity<ViewState>,
        again: crate::Handler,
        cx: &mut Context<Self>,
    ) {
        let action = Some(SharedString::from("Try again"));
        match error {
            None => {
                self.end(operation, true, cx);
                state.update(cx, |state, cx| state.show_empty(CANCELLED, action, Some(again), cx));
            }
            Some(error) if sgd_core::busy(error).is_some() => {
                self.end(operation, false, cx);
                // (read again with the next refresh; the files are due already)
                self.interrupted |= *state == self.commits_state;
                state.update(cx, |state, cx| state.show_empty(BUSY_IN_SHORT, action, Some(again), cx));
                cx.emit(CompareEvent::ReadBusy);
            }
            Some(error) => {
                let reason = OperationError::from_error(error, None).summary;
                let message = format!("{what} {reason}");
                state.update(cx, |state, cx| state.show_error(message, action, Some(again), cx));
                if let Some(operation) = operation {
                    self.operations.update(cx, |tracker, cx| tracker.fail_with(operation.id(), error, cx));
                }
            }
        }
    }

    fn again(&self, cx: &mut Context<Self>, run: impl Fn(&mut Self, &mut Context<Self>) + 'static) -> crate::Handler {
        let this = cx.entity().downgrade();
        Rc::new(move |_, cx| {
            this.update(cx, |this, cx| run(this, cx)).ok();
        })
    }

    /// The states of both lists, for what concerns the pair.
    fn show_both(&mut self, cx: &mut Context<Self>, show: impl Fn(&mut ViewState, &mut Context<ViewState>) + 'static) {
        self.commits_state.update(cx, |state, cx| show(state, cx));
        self.files_state.update(cx, |state, cx| show(state, cx));
    }
}

/// The same comparison from the other side. The base is the one for both orders (else it is uncertain).
fn mirrored(found: &BranchComparison) -> BranchComparison {
    BranchComparison {
        one: found.two.clone(),
        two: found.one.clone(),
        ahead: found.behind,
        behind: found.ahead,
        base: found.base.clone(),
        is_shallow: found.is_shallow,
    }
}

/// Replaces a side that names what is checked out otherwise than the list does: HEAD can spell the branch in other capitals
/// than it is stored in, where the disk takes the two for one name, and a bare repository's status names no branch at all.
fn as_listed(sides: &mut Sides, branches: &[HistoryBranch], status: &RepositoryStatus, is_bare: bool) {
    let head = match &status.branch {
        Some(branch) => CompareSide::Branch(format!("refs/heads/{branch}")),
        None if is_bare => CompareSide::DetachedHead,
        None => return,
    };
    if branches.iter().any(|branch| head.is(branch)) {
        return;
    }
    let Some(listed) = branches.iter().find(|branch| branch.is_current) else { return };
    for side in sides.iter_mut().flatten().filter(|side| **side == head) {
        *side = CompareSide::of(listed);
    }
}

/// The second side when the start names none: the one used last, else the local `main`, else the local `master`.
fn second_side(
    branches: &[HistoryBranch],
    first: Option<&CompareSide>,
    last: Option<&CompareSide>,
) -> Option<CompareSide> {
    let local = |name: &str| CompareSide::Branch(format!("refs/heads/{name}"));
    [last.cloned(), Some(local("main")), Some(local("master"))]
        .into_iter()
        .flatten()
        .find(|side| Some(side) != first && branches.iter().any(|branch| side.is(branch)))
}

fn commits_text(count: usize) -> String {
    if count == 1 { "1 commit".to_string() } else { format!("{} commits", group(count)) }
}

fn capitalized(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

fn estimate_page(items: &Items) -> i64 {
    256 + items.iter().map(|item| 320 + 2 * (item.commit.subject.len() + item.commit.author.len()) as i64).sum::<i64>()
}

fn estimate_files(files: &Files) -> i64 {
    64 + files
        .iter()
        .map(|file| 200 + 2 * (file.path.len() + file.old_path.as_ref().map_or(0, String::len)) as i64)
        .sum::<i64>()
}
