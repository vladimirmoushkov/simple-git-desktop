//! Port of `Workflow/SubmodulesWorkflow.cs`.
//!
//! The open checkout's submodules as sub-repositories: the "Submodules" row under the Changes lists, the Submodules
//! list (in place of the lists, like the stash list), and the detail shown in the comparison area for a selected
//! submodule (a Changes row or a list row). The list itself comes from files after every status read
//! (`Git::list_submodules`, no Git process); "changed inside" comes from `SubmoduleScan`. Git runs only on demand: the
//! list's distances ("moved +3") and `.gitmodules` when the list is open, and a detail's commits when it is shown;
//! both are cached by their inputs (commit IDs, the file's stamp). UI thread.
//!
//! Deviations:
//! - An entity that never reads or updates another workflow (GPUI leases an entity while it is updated, and C#'s
//!   workflows call each other freely). What C# reads from `_owner` is handed in: the session and the entries with
//!   `apply`, the Changes unstaged list with `apply`, `show_row` and `inside_changed`, and the view and whether the
//!   stash pane is open with `view_changed`. What C# does to `_owner` is an event the controller handles:
//!   `OpenListRequested` (close the stash pane, keep the view, switch to Changes) and `Closed` (reveal the Changes
//!   comparison).
//! - `SubmoduleDetail` is a plain value (`detail()`), read by the view after `cx.notify()`.
//! - The distance reads wait in a queue and start when one ends (`PARALLEL` at a time) instead of blocking tasks on a
//!   semaphore.
//! - The detail's "Reading commits…" appears after 150 ms from a timer task, as C#'s timer posts.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use gpui::{AppContext as _, Context, Entity, EventEmitter, Task};
use sgd_core::{Cancel, Commit, SubmoduleCommits, SubmoduleDeclaration, SubmoduleEntry, is_cancelled};

use super::submodule_scan::INSIDE_LIMIT;
use super::{CommitItem, FileItem, FileList, SubmoduleScan, WorkspaceSession, WorkspaceView, group};
use crate::caching::LruCache;
use crate::operations::OperationError;
use crate::settings::PathKeys;

/// Commits listed on each side in a detail.
pub const COMMIT_LIMIT: usize = 10;

/// Distances counted at the same time while the list is open.
pub const PARALLEL: usize = 2;

pub const LIST_PLACEHOLDER: &str = "Select a submodule";

/// How a submodule's row reads at a glance (its tag's color).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmoduleStateKind {
    UpToDate,
    Attention,
    Checking,
    NotInitialized,
}

/// "3 commits ahead of", "2 commits behind", "3 commits ahead of and 2 behind". C#: `SubmoduleItem.Apart`.
pub fn apart(ahead: usize, behind: usize) -> String {
    match (ahead, behind) {
        (1.., 1..) => format!("{} ahead of and {} behind", commits(ahead), group(behind)),
        (1.., _) => format!("{} ahead of", commits(ahead)),
        (_, 1..) => format!("{} behind", commits(behind)),
        _ => "the same commit as".to_string(),
    }
}

/// "1 commit", "3 commits". C#: `SubmoduleItem.Commits`.
pub fn commits(count: usize) -> String {
    if count == 1 { "1 commit".to_string() } else { format!("{} commits", group(count)) }
}

/// The first 8 characters of an object ID. C#: `SubmoduleItem.Short`.
pub fn short(id: &str) -> &str {
    if id.len() > 8 { &id[..8] } else { id }
}

/// A row of the Submodules list: the path, a state tag ("moved +3", "2 changed inside", "up to date", "not
/// initialized", "checking…") and under it the branch or "detached", the checked-out commit and the recorded one
/// ("recorded a1b2c3d4", or "as recorded"). Immutable; the list rebuilds a row when its state changes.
/// C#: `SubmoduleItem`.
#[derive(Debug, PartialEq, Eq)]
pub struct SubmoduleItem {
    pub entry: SubmoduleEntry,
    /// Changes inside its checkout (status entries), when read.
    pub inside_count: Option<i32>,
    pub is_checking: bool,
    /// Commits the checkout has that the recorded commit lacks (ahead), and the reverse (behind), when counted.
    pub distance: Option<(usize, usize)>,
    /// The folders above it ("tools" for "tools/lint"), muted after the name.
    pub folder: String,
    /// Checked out at another commit than the superproject records.
    pub is_moved: bool,
    /// "moved +3", "moved +3 −1 · 2 inside", "2 changed inside", "up to date", "not initialized", "checking…".
    pub state_text: String,
    pub kind: SubmoduleStateKind,
    /// "main · e4f5a6b7 · recorded a1b2c3d4", "detached · 7d6c5b4a · as recorded", "recorded 3b2a190c".
    pub detail_text: String,
    pub tooltip: String,
}

impl SubmoduleItem {
    pub fn new(
        entry: SubmoduleEntry,
        inside: Option<i32>,
        checking: bool,
        distance: Option<(usize, usize)>,
    ) -> SubmoduleItem {
        let folder = entry.path.rfind('/').map(|slash| entry.path[..slash].to_string()).unwrap_or_default();
        let is_moved = entry.is_initialized()
            && entry.head.as_deref().is_some_and(|head| !head.eq_ignore_ascii_case(&entry.recorded));
        let is_checking = checking && inside.is_none();
        let mut item = SubmoduleItem {
            inside_count: inside,
            is_checking,
            distance,
            folder,
            is_moved,
            state_text: String::new(),
            kind: SubmoduleStateKind::UpToDate,
            detail_text: String::new(),
            tooltip: String::new(),
            entry,
        };
        let (state_text, kind) = item.describe();
        item.state_text = state_text;
        item.kind = kind;
        item.detail_text = if !item.entry.is_initialized() {
            format!("recorded {}", short(&item.entry.recorded))
        } else {
            format!(
                "{} · {} · {}",
                item.entry.branch.as_deref().unwrap_or("detached"),
                item.entry.head.as_deref().map(short).unwrap_or("unknown commit"),
                if item.is_moved { format!("recorded {}", short(&item.entry.recorded)) } else { "as recorded".into() }
            )
        };
        item.tooltip = format!("{}\n{}", item.entry.path, item.sentence());
        item
    }

    pub fn path(&self) -> &str {
        &self.entry.path
    }

    pub fn name(&self) -> &str {
        self.entry.name()
    }

    pub fn has_folder(&self) -> bool {
        !self.folder.is_empty()
    }

    pub fn is_initialized(&self) -> bool {
        self.entry.is_initialized()
    }

    pub fn needs_attention(&self) -> bool {
        self.is_moved || self.inside_count.is_some_and(|count| count > 0)
    }

    pub fn is_attention(&self) -> bool {
        self.kind == SubmoduleStateKind::Attention
    }

    pub fn is_not_initialized(&self) -> bool {
        self.kind == SubmoduleStateKind::NotInitialized
    }

    /// "web in libs, moved, 3 commits ahead, on main".
    pub fn accessible_name(&self) -> String {
        let mut text =
            if self.has_folder() { format!("{} in {}", self.name(), self.folder) } else { self.name().to_string() };
        text.push_str(&format!(", {}", self.state_text.replace(" · ", ", ")));
        if self.entry.is_initialized() {
            match &self.entry.branch {
                Some(branch) => text.push_str(&format!(", on {branch}")),
                None => text.push_str(", detached"),
            }
        }
        text
    }

    /// The same row (the list keeps the shown object when the rebuilt one says the same).
    pub fn same_as(&self, other: &SubmoduleItem) -> bool {
        self.entry == other.entry
            && self.inside_count == other.inside_count
            && self.is_checking == other.is_checking
            && self.distance == other.distance
    }

    fn describe(&self) -> (String, SubmoduleStateKind) {
        if !self.entry.is_initialized() {
            return ("not initialized".into(), SubmoduleStateKind::NotInitialized);
        }
        let inside = self.inside_count.filter(|count| *count > 0).map(|count| FileItem::inside_caption(Some(count)));
        if self.is_moved {
            let moved = match self.distance {
                Some((ahead, behind)) if ahead > 0 && behind > 0 => {
                    format!("moved +{} −{}", group(ahead), group(behind))
                }
                Some((ahead, _)) if ahead > 0 => format!("moved +{}", group(ahead)),
                Some((_, behind)) if behind > 0 => format!("moved −{}", group(behind)),
                _ => "moved".to_string(),
            };
            return match inside {
                Some(_) => (
                    format!("{moved} · {} inside", group(self.inside_count.unwrap_or_default() as usize)),
                    SubmoduleStateKind::Attention,
                ),
                None => (moved, SubmoduleStateKind::Attention),
            };
        }
        if let Some(inside) = inside {
            return (inside, SubmoduleStateKind::Attention);
        }
        if self.is_checking {
            return ("checking…".into(), SubmoduleStateKind::Checking);
        }
        if self.entry.head.is_none() {
            ("commit unknown".into(), SubmoduleStateKind::Checking)
        } else {
            ("up to date".into(), SubmoduleStateKind::UpToDate)
        }
    }

    fn sentence(&self) -> String {
        let entry = &self.entry;
        if entry.linked {
            return format!(
                "Its folder is reached through a link and is left alone. The superproject records {}.",
                short(&entry.recorded)
            );
        }
        if !entry.is_initialized() {
            return format!(
                "Not initialized: its files are not checked out. The superproject records {}.",
                short(&entry.recorded)
            );
        }
        let at = entry.head.as_deref().map(short).unwrap_or("an unknown commit");
        let location = match &entry.branch {
            Some(branch) => format!("on {branch} at {at}"),
            None => format!("detached at {at}"),
        };
        let position = if self.is_moved {
            match self.distance {
                Some((ahead, behind)) => format!(", {} the recorded {}", apart(ahead, behind), short(&entry.recorded)),
                None => format!(", not at the recorded {}", short(&entry.recorded)),
            }
        } else {
            ", the recorded commit".to_string()
        };
        let inside = match self.inside_count {
            None => String::new(),
            Some(0) => " No changes inside.".to_string(),
            Some(1) => " 1 change inside.".to_string(),
            Some(count) => format!(" {} changes inside.", group(count.max(0) as usize)),
        };
        format!("Checked out {location}{position}.{inside}")
    }
}

/// One commit named in a submodule's detail: "Recorded" or "Checked out", its short ID, subject and byline.
/// C#: `SubmoduleCommitLine`.
#[derive(Debug, Clone)]
pub struct SubmoduleCommitLine {
    pub label: String,
    pub short_id: String,
    pub subject: String,
    /// None: the commit isn't in the submodule's repository.
    commit: Option<Arc<CommitItem>>,
}

impl SubmoduleCommitLine {
    /// "Author · 5 days ago".
    pub fn meta(&self, now: DateTime<Utc>) -> String {
        self.commit.as_ref().map(|commit| format!("{} · {}", commit.author, commit.age(now))).unwrap_or_default()
    }

    pub fn accessible_name(&self, now: DateTime<Utc>) -> String {
        format!("{}: {}, {}, {}", self.label, self.subject, self.short_id, self.meta(now))
    }
}

/// The comparison area for a submodule (a selected submodule row in Changes, or the selected row of the Submodules
/// list): the recorded commit and the checked-out (or staged) commit with their subjects, how many commits apart they
/// are and which, whether the submodule has changes inside, and its actions. The commits are read on demand, off the
/// UI thread, and cached by the two commit IDs. C#: `SubmoduleDetail`.
#[derive(Debug, Clone, Default)]
pub struct SubmoduleDetail {
    /// The folder name ("web").
    pub name: String,
    /// The path in the superproject when it has folders ("libs/web"), else empty.
    pub path_text: String,
    /// "submodule at libs/web · https://example.com/acme/web.git".
    pub subtitle: String,
    /// "a1b2c3d4 → e4f5a6b7" when the two commits differ.
    pub range_text: String,
    /// One sentence: what the superproject records and what is checked out, or why nothing is.
    pub summary: String,
    pub from: Option<SubmoduleCommitLine>,
    pub to: Option<SubmoduleCommitLine>,
    /// "3 commits ahead of the recorded commit:" above `commits`.
    pub distance_text: String,
    /// The commits between the two, newest first (those ahead, then those behind), up to `COMMIT_LIMIT` of each.
    pub commits: Vec<Arc<CommitItem>>,
    /// "and 12 more" under the commits.
    pub more_text: String,
    /// "2 changes inside: open web to commit them there.", "No changes inside.", "Checking for changes inside…".
    pub inside_text: String,
    /// A commit others cannot fetch, or one the submodule lacks (amber note), else empty.
    pub warning: String,
    /// "Reading commits…" once a read has taken 150 ms.
    pub loading_text: String,
    pub show_stage_pointer: bool,
    pub show_check_out_recorded: bool,
    pub show_pull_latest: bool,
    pub show_initialize: bool,
    pub show_open: bool,
    /// Which shown button is the primary one: Stage the new pointer in Changes, Open in the list (or with nothing to
    /// stage).
    pub stage_pointer_is_primary: bool,
    pub open_is_primary: bool,
    /// "Check out the recorded a1b2c3d4".
    pub check_out_recorded_text: String,
    /// "Pull latest from main" (the branch `.gitmodules` names), or "Pull latest".
    pub pull_latest_text: String,
}

impl SubmoduleDetail {
    pub fn has_range(&self) -> bool {
        !self.range_text.is_empty()
    }

    pub fn has_from(&self) -> bool {
        self.from.is_some()
    }

    pub fn has_to(&self) -> bool {
        self.to.is_some()
    }

    pub fn has_distance(&self) -> bool {
        !self.distance_text.is_empty()
    }

    pub fn has_commits(&self) -> bool {
        !self.commits.is_empty()
    }

    pub fn has_more(&self) -> bool {
        !self.more_text.is_empty()
    }

    pub fn has_inside(&self) -> bool {
        !self.inside_text.is_empty()
    }

    pub fn has_warning(&self) -> bool {
        !self.warning.is_empty()
    }

    pub fn is_loading(&self) -> bool {
        !self.loading_text.is_empty()
    }

    /// Open leads the actions when it is the primary one, else it follows Stage the new pointer.
    pub fn show_open_first(&self) -> bool {
        self.show_open && self.open_is_primary
    }

    pub fn show_open_after_stage(&self) -> bool {
        self.show_open && !self.open_is_primary
    }
}

/// What the controller handles (C#: `TargetChanged` and `ListApplied`, and the `_owner` calls).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmodulesEvent {
    /// The detail's subject changed (the submodule commands re-evaluate).
    TargetChanged,
    /// The list's rows were rebuilt.
    ListApplied,
    /// `open_list` needs the Changes tab with the stash pane closed (C#: `Stashes.Close`, `Changes.KeepView`,
    /// `SetView(Changes)`).
    OpenListRequested,
    /// The list was closed (C#: `Changes.Reveal` when the Changes view is shown).
    Closed,
}

type Key = (String, String, String);

struct Distance {
    key: Key,
    directory: PathBuf,
    recorded: String,
    head: String,
}

/// C#: `SubmodulesWorkflow`.
pub struct SubmodulesWorkflow {
    scan: Entity<SubmoduleScan>,
    session: Option<Rc<WorkspaceSession>>,
    view: WorkspaceView,
    stash_open: bool,
    unstaged: FileList,
    commits: LruCache<Key, Arc<SubmoduleCommits>>,
    distances: LruCache<Key, Option<(usize, usize)>>,
    unreferenced: LruCache<(String, String), Option<usize>>,
    counting: HashSet<Key>,
    distance_queue: VecDeque<Distance>,
    distance_running: usize,
    epoch: u64,
    lifetime: Cancel,
    detail_ticket: u64,
    detail_cancel: Option<Cancel>,
    detail_task: Option<Task<()>>,
    loading_timer: Option<Task<()>>,
    declarations_ticket: u64,
    declarations_cancel: Option<Cancel>,
    declarations_task: Option<Task<()>>,
    /// The checkout whose `.gitmodules` is being read, or none.
    declarations_reading: Option<String>,
    declarations: Option<(PathBuf, String, Vec<SubmoduleDeclaration>)>,
    checkout: Option<String>,
    entries: Vec<SubmoduleEntry>,
    items: Vec<Arc<SubmoduleItem>>,
    is_open: bool,
    list_selection: Option<Arc<SubmoduleItem>>,
    row: Option<Arc<FileItem>>,
    detail_visible: bool,
    target: Option<SubmoduleEntry>,
    target_commits: Option<Arc<SubmoduleCommits>>,
    /// The commits on no branch the target's checkout would leave behind: the outer `None` is "not read for this
    /// target", the inner one "Git could not count them".
    target_unreferenced: Option<Option<usize>>,
    detail: SubmoduleDetail,
    detail_key: Option<Key>,
    distance_reads: usize,
    detail_reads: usize,
}

impl EventEmitter<SubmodulesEvent> for SubmodulesWorkflow {}

impl SubmodulesWorkflow {
    pub fn new(scan: Entity<SubmoduleScan>) -> Self {
        SubmodulesWorkflow {
            scan,
            session: None,
            view: WorkspaceView::Changes,
            stash_open: false,
            unstaged: FileList::default(),
            commits: LruCache::with_limits(64, 4 * 1024 * 1024, |commits: &Arc<SubmoduleCommits>| {
                512 + 256 * (commits.ahead_commits.len() + commits.behind_commits.len()) as i64
            }),
            distances: LruCache::new(512),
            unreferenced: LruCache::new(64),
            counting: HashSet::new(),
            distance_queue: VecDeque::new(),
            distance_running: 0,
            epoch: 0,
            lifetime: Cancel::new(),
            detail_ticket: 0,
            detail_cancel: None,
            detail_task: None,
            loading_timer: None,
            declarations_ticket: 0,
            declarations_cancel: None,
            declarations_task: None,
            declarations_reading: None,
            declarations: None,
            checkout: None,
            entries: Vec::new(),
            items: Vec::new(),
            is_open: false,
            list_selection: None,
            row: None,
            detail_visible: false,
            target: None,
            target_commits: None,
            target_unreferenced: None,
            detail: SubmoduleDetail::default(),
            detail_key: None,
            distance_reads: 0,
            detail_reads: 0,
        }
    }

    /// The detail the comparison area shows for a submodule.
    pub fn detail(&self) -> &SubmoduleDetail {
        &self.detail
    }

    /// Distance reads started so far (tests, self-checks).
    pub fn distance_reads(&self) -> usize {
        self.distance_reads
    }

    /// Detail reads started so far (tests, self-checks).
    pub fn detail_reads(&self) -> usize {
        self.detail_reads
    }

    // ------------------------------------------------------------------ the row under the Changes lists

    /// Needs attention first (moved or changed inside), then the rest, each by path.
    pub fn items(&self) -> &[Arc<SubmoduleItem>] {
        &self.items
    }

    /// The submodules as the index lists them, from the last status read.
    pub fn entries(&self) -> &[SubmoduleEntry] {
        &self.entries
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    pub fn has_submodules(&self) -> bool {
        !self.items.is_empty()
    }

    pub fn not_initialized(&self) -> usize {
        self.items.iter().filter(|item| !item.is_initialized()).count()
    }

    pub fn can_initialize_all(&self) -> bool {
        self.items.iter().any(|item| !item.is_initialized() && !item.entry.linked)
    }

    /// "1 not initialized" (accent, before the row's chevron), or empty.
    pub fn row_caption(&self) -> String {
        match self.not_initialized() {
            0 => String::new(),
            count => format!("{} not initialized", group(count)),
        }
    }

    pub fn has_row_caption(&self) -> bool {
        self.not_initialized() > 0
    }

    /// "Submodules, 4, 1 not initialized".
    pub fn row_accessible_name(&self) -> String {
        if self.has_row_caption() {
            format!("Submodules, {}, {}", group(self.count()), self.row_caption())
        } else {
            format!("Submodules, {}", group(self.count()))
        }
    }

    pub fn row_tooltip(&self) -> String {
        if self.count() == 1 {
            "Show the submodule of this checkout".to_string()
        } else {
            format!("Show the {} submodules of this checkout", group(self.count()))
        }
    }

    // ------------------------------------------------------------------ the list page

    /// The Submodules list is shown instead of the Changes lists.
    pub fn is_open(&self) -> bool {
        self.is_open
    }

    /// The highlighted row of the list; its detail is shown in the comparison area.
    pub fn list_selection(&self) -> Option<&Arc<SubmoduleItem>> {
        self.list_selection.as_ref()
    }

    pub fn set_list_selection(&mut self, selection: Option<Arc<SubmoduleItem>>, cx: &mut Context<Self>) {
        if option_ptr_eq(selection.as_ref(), self.list_selection.as_ref()) {
            return;
        }
        self.list_selection = selection;
        cx.notify();
        if self.is_open {
            self.update_detail(cx);
        }
    }

    /// The comparison area shows `detail` instead of a file comparison.
    pub fn detail_visible(&self) -> bool {
        self.detail_visible
    }

    /// The submodule the detail shows (its entry as last listed), if any.
    pub fn target(&self) -> Option<&SubmoduleEntry> {
        self.target.as_ref()
    }

    /// The Changes row the detail shows (a selected submodule row), or none for a list row.
    pub fn target_row(&self) -> Option<&Arc<FileItem>> {
        if self.is_open { None } else { self.row.as_ref() }
    }

    /// The detail's commits as last read (none while reading or for an uninitialized submodule).
    pub fn target_commits(&self) -> Option<&Arc<SubmoduleCommits>> {
        self.target_commits.as_ref()
    }

    /// The detached checkout's commits on no branch, when the detail read them (the checkout guard).
    pub fn target_unreferenced(&self) -> Option<Option<usize>> {
        self.target_unreferenced
    }

    /// Shows the list (the row under the Changes lists), in the Changes tab.
    pub fn open_list(&mut self, cx: &mut Context<Self>) {
        if !self.has_submodules() || self.session.as_ref().is_none_or(|session| session.location.is_bare) {
            return;
        }
        // The controller closes the stash pane, keeps a clean checkout from switching to History and shows Changes.
        cx.emit(SubmodulesEvent::OpenListRequested);
        let keep = self.list_selection.as_ref().filter(|selected| self.items.iter().any(|i| Arc::ptr_eq(i, selected)));
        if keep.is_none() {
            let first = self.items.first().cloned();
            self.set_list_selection(first, cx);
        }
        self.set_open(true, cx);
        self.read_declarations(cx);
        self.count_distances(cx);
    }

    /// Esc, Backspace, Alt+Left or the back button: back to the Changes lists.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if !self.is_open {
            return;
        }
        self.set_open(false, cx);
        cx.emit(SubmodulesEvent::Closed);
    }

    fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.is_open != open {
            self.is_open = open;
            cx.notify();
            self.update_detail(cx);
        }
    }

    /// Selects the row of `path` in the list (after returning from a submodule).
    pub fn select_in_list(&mut self, path: &str, cx: &mut Context<Self>) {
        if let Some(item) = self.items.iter().find(|item| item.path() == path).cloned() {
            self.set_list_selection(Some(item), cx);
        }
    }

    // ------------------------------------------------------------------ after each status read

    /// The checkout's submodules as listed with the status (worker, files only); rows and the detail follow.
    /// `unstaged`: the Changes list (the detail's fallback row for the "changed inside" text).
    pub fn apply(
        &mut self,
        session: Rc<WorkspaceSession>,
        entries: Vec<SubmoduleEntry>,
        unstaged: FileList,
        cx: &mut Context<Self>,
    ) {
        let git_directory = session.location.git_directory.to_string_lossy().into_owned();
        if self.checkout.as_deref().is_none_or(|checkout| !PathKeys::same(Some(checkout), Some(&git_directory))) {
            self.reset(cx);
            self.checkout = Some(git_directory);
        }
        self.session = Some(session);
        self.unstaged = unstaged;
        self.entries = entries;
        self.rebuild(cx);
        if self.is_open && self.items.is_empty() {
            self.close(cx);
        }
        if self.is_open {
            self.count_distances(cx);
        }
        self.update_detail(cx);
    }

    /// Another checkout, or none: the list closes and the reads stop.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        let lifetime = std::mem::take(&mut self.lifetime);
        crate::dialogs::cancel_off_ui(lifetime, cx);
        self.epoch += 1;
        self.distance_queue.clear();
        self.distance_running = 0;
        self.counting.clear();
        self.cancel_detail(cx);
        self.cancel_declarations(cx);
        self.declarations_reading = None;
        self.checkout = None;
        self.session = None;
        self.entries = Vec::new();
        self.row = None;
        self.declarations = None;
        self.unstaged = FileList::default();
        self.set_list_selection(None, cx);
        self.set_open(false, cx);
        if !self.items.is_empty() {
            self.items = Vec::new();
            cx.notify();
        }
        self.update_detail(cx);
    }

    /// F5: what can change without a commit ID changing (a push, a new branch) is read again.
    pub fn forget(&mut self) {
        self.commits.clear();
        self.unreferenced.clear();
        self.detail_key = None;
    }

    /// "Changed inside" answers arrived (`SubmoduleScan`).
    pub fn inside_changed(&mut self, unstaged: FileList, cx: &mut Context<Self>) {
        if self.entries.is_empty() {
            return;
        }
        self.unstaged = unstaged;
        self.rebuild(cx);
        if self.detail_visible
            && let Some(target) = self.target.clone()
        {
            self.apply_inside(&target, cx);
        }
    }

    /// The Changes selection changed or the Changes comparison was revealed: a submodule row shows its detail.
    pub fn show_row(&mut self, row: Option<Arc<FileItem>>, unstaged: FileList, cx: &mut Context<Self>) {
        self.row = row.filter(|row| row.is_submodule());
        self.unstaged = unstaged;
        if !self.is_open {
            self.update_detail(cx);
        }
    }

    /// The view or the stash pane changed (or the list): whether the detail is what the comparison area shows.
    pub fn view_changed(&mut self, view: WorkspaceView, stash_open: bool, cx: &mut Context<Self>) {
        self.view = view;
        self.stash_open = stash_open;
        self.update_detail(cx);
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let counts = match &session {
            Some(session) => self.scan.read(cx).inside_counts_for(&session.location).clone(),
            None => Default::default(),
        };
        let status = session.as_ref().map(|session| &session.status);
        let mut items: Vec<Arc<SubmoduleItem>> = self
            .entries
            .iter()
            .map(|entry| {
                let inside: Option<i32> = match counts.get(&entry.path) {
                    Some(count) => Some(*count as i32),
                    None => status.filter(|status| status.submodule_content).map(|status| {
                        i32::from(
                            status.changes.iter().any(|change| change.path == entry.path && change.changed_inside),
                        )
                    }),
                };
                let checking = entry.is_initialized()
                    && inside.is_none()
                    && status.is_some_and(|status| !status.submodule_content);
                let distance = self.distance_of(entry);
                let item = SubmoduleItem::new(entry.clone(), inside, checking, distance);
                match self.items.iter().find(|shown| shown.path() == entry.path) {
                    Some(shown) if shown.same_as(&item) => shown.clone(),
                    _ => Arc::new(item),
                }
            })
            .collect();
        items.sort_by(|a, b| (!a.needs_attention()).cmp(&!b.needs_attention()).then_with(|| a.path().cmp(b.path())));
        let highlighted = self.list_selection.as_ref().map(|item| item.path().to_string());
        if items.len() != self.items.len() || !items.iter().zip(&self.items).all(|(a, b)| Arc::ptr_eq(a, b)) {
            self.items = items;
            cx.notify();
        }
        if let Some(highlighted) = highlighted {
            let next =
                self.items.iter().find(|item| item.path() == highlighted).or_else(|| self.items.first()).cloned();
            self.set_list_selection(next, cx);
        }
        cx.emit(SubmodulesEvent::ListApplied);
    }

    fn distance_of(&self, entry: &SubmoduleEntry) -> Option<(usize, usize)> {
        let (repository, head) = (entry.git_directory.as_ref()?, entry.head.as_ref()?);
        if *head == entry.recorded {
            return None;
        }
        self.distances.try_get(&(repository.to_string_lossy().into_owned(), entry.recorded.clone(), head.clone()))?
    }

    // ------------------------------------------------------------------ on demand: distances and .gitmodules

    /// The open list counts how far each moved submodule is from its recorded commit (once per pair of commits).
    fn count_distances(&mut self, cx: &mut Context<Self>) {
        if self.session.is_none() {
            return;
        }
        for entry in self.entries.clone() {
            let (Some(repository), Some(head)) = (&entry.git_directory, &entry.head) else { continue };
            if *head == entry.recorded {
                continue;
            }
            let key = (repository.to_string_lossy().into_owned(), entry.recorded.clone(), head.clone());
            if self.distances.try_get(&key).is_some() || !self.counting.insert(key.clone()) {
                continue;
            }
            self.distance_reads += 1;
            self.distance_queue.push_back(Distance {
                key,
                directory: entry.directory.clone(),
                recorded: entry.recorded.clone(),
                head: head.clone(),
            });
        }
        self.start_distances(cx);
    }

    fn start_distances(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        while self.distance_running < PARALLEL {
            let Some(job) = self.distance_queue.pop_front() else { return };
            self.distance_running += 1;
            let epoch = self.epoch;
            let cancel = self.lifetime.clone();
            let git = session.git.clone();
            let Distance { key, directory, recorded, head } = job;
            let read = cx.background_spawn({
                let cancel = cancel.clone();
                crate::threading::guarded_read(async move {
                    git.count_submodule_distance(&directory, &recorded, &head, &cancel)
                })
            });
            cx.spawn(async move |this, cx| {
                let outcome = read.await;
                crate::latency::draw_main_soon();
                this.update(cx, |this, cx| {
                    if this.epoch != epoch {
                        return;
                    }
                    this.distance_running = this.distance_running.saturating_sub(1);
                    this.start_distances(cx);
                    if cancel.is_cancelled() || outcome.as_ref().is_err_and(is_cancelled) {
                        return;
                    }
                    // A failed read counts as "unknown" (cached, so the list does not ask again and again).
                    let distance = outcome.ok().flatten();
                    this.counting.remove(&key);
                    this.distances.set(key, distance);
                    this.rebuild(cx);
                })
                .ok();
            })
            .detach();
        }
    }

    /// URLs and branches from `.gitmodules`, read when the list opens and kept while the file is unchanged.
    fn read_declarations(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        let Some(worktree) = session.location.worktree_path.clone() else { return };
        // One read at a time for the checkout: every detail shown asks, the first read answers them all.
        let worktree_text = worktree.to_string_lossy().into_owned();
        if self
            .declarations_reading
            .as_deref()
            .is_some_and(|reading| PathKeys::same(Some(reading), Some(&worktree_text)))
        {
            return;
        }
        self.declarations_reading = Some(worktree_text);
        self.declarations_ticket += 1;
        let ticket = self.declarations_ticket;
        let cancel = Cancel::new();
        if let Some(previous) = self.declarations_cancel.replace(cancel.clone()) {
            crate::dialogs::cancel_off_ui(previous, cx);
        }
        let known = self.declarations.as_ref().map(|(file, stamp, _)| (file.clone(), stamp.clone()));
        let (git, location) = (session.git.clone(), session.location.clone());
        let read = cx.background_spawn({
            let cancel = cancel.clone();
            crate::threading::guarded_read(async move {
                let file = worktree.join(".gitmodules");
                let stamp = match std::fs::metadata(&file) {
                    Ok(info) => format!(
                        "{}:{}",
                        info.len(),
                        info.modified()
                            .ok()
                            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|elapsed| elapsed.as_nanos())
                            .unwrap_or(0)
                    ),
                    Err(_) => "-".to_string(),
                };
                if let Some((cached, cached_stamp)) = &known
                    && PathKeys::same(Some(&cached.to_string_lossy()), Some(&file.to_string_lossy()))
                    && *cached_stamp == stamp
                {
                    return Ok((file, stamp, None));
                }
                let declarations = git.read_submodule_declarations(&location, &cancel)?;
                anyhow::Ok((file, stamp, Some(declarations)))
            })
        });
        self.declarations_task = Some(cx.spawn(async move |this, cx| {
            let outcome = read.await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if ticket != this.declarations_ticket {
                    return;
                }
                this.declarations_task = None;
                this.declarations_reading = None;
                let Ok((file, stamp, declarations)) = outcome else { return };
                let Some(declarations) = declarations else { return };
                this.declarations = Some((file, stamp, declarations));
                if this.detail_visible
                    && let Some(target) = this.target.clone()
                {
                    this.apply_header(&target);
                    this.detail.pull_latest_text = this.pull_latest_text(&target.path);
                    cx.notify();
                }
                cx.emit(SubmodulesEvent::TargetChanged);
            })
            .ok();
        }));
    }

    /// What `.gitmodules` declares for `path`, when read.
    pub fn declaration_of(&self, path: &str) -> Option<&SubmoduleDeclaration> {
        self.declarations.as_ref()?.2.iter().find(|item| item.path == path)
    }

    /// The branch `.gitmodules` names for `path` ("" and "." mean the remote's HEAD: none).
    pub fn declared_branch(&self, path: &str) -> Option<&str> {
        self.declaration_of(path)?.branch.as_deref().filter(|branch| !branch.is_empty() && *branch != ".")
    }

    fn pull_latest_text(&self, path: &str) -> String {
        match self.declared_branch(path) {
            Some(branch) => format!("Pull latest from {branch}"),
            None => "Pull latest".to_string(),
        }
    }

    fn cancel_declarations(&mut self, cx: &mut Context<Self>) {
        self.declarations_ticket += 1;
        self.declarations_task = None;
        if let Some(cancel) = self.declarations_cancel.take() {
            crate::dialogs::cancel_off_ui(cancel, cx);
        }
    }

    fn cancel_detail(&mut self, cx: &mut Context<Self>) {
        self.detail_ticket += 1;
        self.detail_task = None;
        self.loading_timer = None;
        if let Some(cancel) = self.detail_cancel.take() {
            crate::dialogs::cancel_off_ui(cancel, cx);
        }
    }

    // ------------------------------------------------------------------ the detail

    fn update_detail(&mut self, cx: &mut Context<Self>) {
        let changes = self.view == WorkspaceView::Changes && !self.stash_open && self.session.is_some();
        let mut target: Option<SubmoduleEntry> = None;
        if changes && self.is_open {
            target = self.list_selection.as_ref().map(|item| item.entry.clone());
        } else if changes && let Some(row) = self.row.clone() {
            target = self.entries.iter().find(|entry| entry.path == row.path).cloned().or_else(|| Self::orphan(&row));
        }
        let visible = changes && (self.is_open || self.row.is_some());
        let changed = target != self.target || visible != self.detail_visible;
        self.target = target;
        self.detail_visible = visible;
        if visible {
            let target = self.target.clone();
            self.show(target, cx);
        } else {
            self.cancel_detail(cx);
            self.detail_key = None;
        }
        if changed {
            cx.emit(SubmodulesEvent::TargetChanged);
        }
        cx.notify();
    }

    /// A submodule row whose path the index no longer lists (removed): shown from the row alone.
    fn orphan(row: &FileItem) -> Option<SubmoduleEntry> {
        let change = row.change.as_ref()?;
        Some(SubmoduleEntry {
            path: row.path.clone(),
            recorded: change.index_object.clone().or_else(|| change.head_object.clone()).unwrap_or_default(),
            directory: PathBuf::new(),
            git_directory: None,
            head: None,
            branch: None,
            stamp: None,
            linked: false,
        })
    }

    fn show(&mut self, entry: Option<SubmoduleEntry>, cx: &mut Context<Self>) {
        let Some(entry) = entry else {
            self.cancel_detail(cx);
            self.detail_key = None;
            self.clear(LIST_PLACEHOLDER);
            return;
        };
        self.apply_header(&entry);
        let (from, to, staged) = self.range(&entry);
        // One action set for the submodule wherever it shows (a Changes row or the list): what it allows follows its
        // state, the checked-out commit against the one the index records. Only the primary button follows the place.
        let moved = entry.is_initialized()
            && entry.head.as_deref().is_some_and(|head| !head.eq_ignore_ascii_case(&entry.recorded));
        self.detail.show_stage_pointer = moved;
        self.detail.show_check_out_recorded = moved;
        self.detail.show_pull_latest = entry.is_initialized();
        self.detail.show_initialize = !entry.is_initialized() && !entry.directory.as_os_str().is_empty();
        self.detail.show_open = entry.is_initialized();
        // The branch Pull latest follows and the URL come from .gitmodules, read once per file stamp.
        if entry.is_initialized() {
            self.read_declarations(cx);
        }
        self.detail.check_out_recorded_text = format!("Check out the recorded {}", short(&entry.recorded));
        self.detail.pull_latest_text = self.pull_latest_text(&entry.path);
        self.detail.stage_pointer_is_primary = !self.is_open && self.detail.show_stage_pointer;
        self.detail.open_is_primary = !self.detail.stage_pointer_is_primary;
        self.apply_inside(&entry, cx);
        if !entry.is_initialized() {
            self.cancel_detail(cx);
            self.detail_key = None;
            self.target_commits = None;
            self.detail.range_text.clear();
            self.detail.from = None;
            self.detail.to = None;
            self.detail.distance_text.clear();
            self.detail.more_text.clear();
            self.detail.warning.clear();
            self.detail.loading_text.clear();
            self.detail.commits = Vec::new();
            self.detail.summary = if entry.directory.as_os_str().is_empty() {
                format!("{} is no longer in the index: committing removes the submodule.", entry.name())
            } else if entry.linked {
                format!("{}'s folder is reached through a link and is left alone.", entry.name())
            } else {
                format!(
                    "Not initialized: {}'s files are not checked out. Initialize clones it and checks out the \
                     recorded commit {}.",
                    entry.name(),
                    short(&entry.recorded)
                )
            };
            return;
        }
        let (Some(from), Some(to_id), Some(repository)) = (from, to.clone(), entry.git_directory.clone()) else {
            self.cancel_detail(cx);
            self.detail_key = None;
            self.target_commits = None;
            self.detail.range_text.clear();
            self.detail.from = None;
            self.detail.to = None;
            self.detail.distance_text.clear();
            self.detail.more_text.clear();
            self.detail.loading_text.clear();
            self.detail.warning.clear();
            self.detail.commits = Vec::new();
            self.detail.summary = match to {
                None => format!(
                    "{}'s checked-out commit could not be read from its files. Open it to see its history.",
                    entry.name()
                ),
                Some(to) if staged => {
                    format!("The staged commit adds {} as a submodule at {}.", entry.name(), short(&to))
                }
                Some(to) => format!("{} is checked out at {}.", entry.name(), short(&to)),
            };
            return;
        };
        let to = to_id;
        self.detail.range_text =
            if from.eq_ignore_ascii_case(&to) { String::new() } else { format!("{} → {}", short(&from), short(&to)) };
        let key: Key = (repository.to_string_lossy().into_owned(), from, to);
        if self.detail_key.as_ref() == Some(&key) {
            return;
        }
        self.detail_key = Some(key.clone());
        if let Some(cached) = self.commits.try_get(&key)
            && (!Self::needs_unreferenced(&entry, staged)
                || self.unreferenced.try_get(&(key.0.clone(), key.2.clone())).is_some())
        {
            self.cancel_detail(cx);
            self.apply_commits(&entry, &cached, staged);
            return;
        }
        self.read(entry, key, staged, cx);
    }

    /// The two commits compared: the index's and the checkout's, or for a staged row HEAD's and the index's.
    fn range(&self, entry: &SubmoduleEntry) -> (Option<String>, Option<String>, bool) {
        if let Some(row) = self.target_row()
            && row.staged
            && let Some(change) = &row.change
        {
            return (change.head_object.clone(), change.index_object.clone(), true);
        }
        ((!entry.recorded.is_empty()).then(|| entry.recorded.clone()), entry.head.clone(), false)
    }

    fn needs_unreferenced(entry: &SubmoduleEntry, staged: bool) -> bool {
        !staged
            && entry.branch.is_none()
            && entry.head.as_deref().is_some_and(|head| !head.eq_ignore_ascii_case(&entry.recorded))
    }

    fn read(&mut self, entry: SubmoduleEntry, key: Key, staged: bool, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        self.cancel_detail(cx);
        let ticket = self.detail_ticket;
        let cancel = Cancel::new();
        self.detail_cancel = Some(cancel.clone());
        self.detail_reads += 1;
        self.target_commits = None;
        self.target_unreferenced = None;
        self.detail.from = None;
        self.detail.to = None;
        self.detail.commits = Vec::new();
        self.detail.distance_text.clear();
        self.detail.more_text.clear();
        self.detail.warning.clear();
        self.detail.summary.clear();
        // The loading line appears only for a read longer than 150 ms (no flash).
        self.loading_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(150)).await;
            this.update(cx, |this, cx| {
                if ticket == this.detail_ticket && this.target_commits.is_none() {
                    this.detail.loading_text = "Reading commits…".to_string();
                    cx.notify();
                }
            })
            .ok();
        }));
        let unreferenced = Self::needs_unreferenced(&entry, staged);
        let known = self.commits.try_get(&key);
        let git = session.git.clone();
        let read = cx.background_spawn({
            let (entry, key, cancel) = (entry.clone(), key.clone(), cancel.clone());
            crate::threading::guarded_read(async move {
                let commits = match known {
                    Some(known) => known,
                    None => Arc::new(git.compare_submodule_commits(
                        &entry.directory,
                        &key.1,
                        &key.2,
                        COMMIT_LIMIT,
                        &cancel,
                    )?),
                };
                let loose = if unreferenced { git.count_unreferenced_commits(&entry, &cancel)? } else { Some(0) };
                anyhow::Ok((commits, loose))
            })
        });
        self.detail_task = Some(cx.spawn(async move |this, cx| {
            let outcome = read.await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if ticket != this.detail_ticket {
                    return;
                }
                this.loading_timer = None;
                this.detail_task = None;
                match outcome {
                    Ok((commits, loose)) => {
                        this.commits.set(key.clone(), commits.clone());
                        if commits.is_comparable() {
                            this.distances.set(key.clone(), Some((commits.ahead, commits.behind)));
                        }
                        if unreferenced {
                            this.unreferenced.set((key.0.clone(), key.2.clone()), loose);
                        }
                        this.apply_commits(&entry, &commits, staged);
                        this.rebuild(cx);
                    }
                    Err(error) if is_cancelled(&error) => {}
                    Err(error) => {
                        this.detail_key = None;
                        this.detail.loading_text.clear();
                        this.detail.summary = format!(
                            "The commits of {} could not be read. {}",
                            entry.name(),
                            OperationError::from_error(&error, None).summary
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn apply_header(&mut self, entry: &SubmoduleEntry) {
        self.detail.name = entry.name().to_string();
        self.detail.path_text = if entry.path.contains('/') { entry.path.clone() } else { String::new() };
        let url = self.declaration_of(&entry.path).and_then(|declaration| declaration.url.as_deref());
        self.detail.subtitle = match url.filter(|url| !url.is_empty()) {
            // (the address as a message shows one: a declaration can carry a password)
            Some(url) => format!("submodule at {} · {}", entry.path, sgd_core::shown_address(url)),
            None => format!("submodule at {}", entry.path),
        };
    }

    fn apply_inside(&mut self, entry: &SubmoduleEntry, cx: &mut Context<Self>) {
        if !entry.is_initialized() {
            self.detail.inside_text.clear();
            return;
        }
        let known = self.session.as_ref().and_then(|session| {
            self.scan.read(cx).inside_counts_for(&session.location).get(&entry.path).map(|count| *count as i64)
        });
        let row =
            self.target_row().cloned().or_else(|| self.unstaged.iter().find(|item| item.path == entry.path).cloned());
        let count: Option<i64> = if let Some(known) = known {
            Some(known)
        } else if let Some(row) = row.as_ref().filter(|row| row.changed_inside()) {
            Some(row.inside_count.map(i64::from).unwrap_or(-1))
        } else if self.session.as_ref().is_some_and(|session| session.status.submodule_content) {
            Some(0)
        } else {
            None
        };
        let name = entry.name();
        self.detail.inside_text = match count {
            None => "Checking for changes inside…".to_string(),
            Some(0) => "No changes inside.".to_string(),
            Some(-1) => format!("Changes inside: open {name} to commit them there."),
            Some(1) => format!("1 change inside: open {name} to commit it there."),
            Some(count) if count >= INSIDE_LIMIT as i64 => {
                format!("More than {} changes inside: open {name} to commit them there.", group(INSIDE_LIMIT))
            }
            Some(many) => format!("{} changes inside: open {name} to commit them there.", group(many as usize)),
        };
    }

    fn apply_commits(&mut self, entry: &SubmoduleEntry, commits: &Arc<SubmoduleCommits>, staged: bool) {
        self.target_commits = Some(commits.clone());
        self.target_unreferenced =
            entry.git_directory.as_ref().zip(commits.to.as_ref()).and_then(|(repository, to)| {
                self.unreferenced.try_get(&(repository.to_string_lossy().into_owned(), to.id.clone()))
            });
        self.detail.loading_text.clear();
        let from_label = if staged { "Last commit records" } else { "Recorded" };
        let to_label = if staged { "Staged" } else { "Checked out" };
        let same = matches!((&commits.from, &commits.to), (Some(from), Some(to)) if from.id == to.id);
        // One commit at both ends: one line says so.
        let from_label =
            if same { if staged { "Recorded and staged" } else { "Recorded and checked out" } } else { from_label };
        self.detail.from = line(from_label, commits.from.as_ref(), commits.from_missing);
        self.detail.to = if same { None } else { line(to_label, commits.to.as_ref(), commits.to_missing) };
        let at = commits.to.as_ref().map(|commit| commit.short_id()).unwrap_or("?").to_string();
        let recorded = commits.from.as_ref().map(|commit| commit.short_id()).unwrap_or("?").to_string();
        let name = entry.name().to_string();
        if !commits.is_comparable() {
            self.detail.summary = if commits.from_missing {
                format!(
                    "{name} does not have the recorded commit {recorded}: it was not fetched there. Check out the \
                     recorded commit fetches it."
                )
            } else {
                format!("{name} does not have the commit {at}.")
            };
            self.detail.distance_text.clear();
            self.detail.more_text.clear();
            self.detail.commits = Vec::new();
            self.detail.warning.clear();
            return;
        }
        if same {
            self.detail.summary = if staged {
                format!("The staged commit is the one the last commit records, {at}.")
            } else {
                format!(
                    "{name} is checked out at the recorded commit {at}{}.",
                    entry.branch.as_ref().map(|branch| format!(", on {branch}")).unwrap_or_default()
                )
            };
        } else {
            self.detail.summary = if staged {
                format!(
                    "The last commit records {recorded}; the staged commit is {at}, {} it.",
                    apart(commits.ahead, commits.behind)
                )
            } else {
                format!(
                    "The superproject records {recorded}; {name} is checked out at {at}{}, {} the recorded commit.",
                    entry.branch.as_ref().map(|branch| format!(" on {branch}")).unwrap_or_default(),
                    apart(commits.ahead, commits.behind)
                )
            };
        }
        self.detail.commits = commits
            .ahead_commits
            .iter()
            .chain(commits.behind_commits.iter())
            .map(|commit: &Commit| Arc::new(CommitItem::new(commit.clone())))
            .collect();
        let side = if staged { "staged" } else { "checked out" };
        self.detail.distance_text = match (commits.ahead, commits.behind) {
            (0, 0) => String::new(),
            (1.., 0) => format!("{} {side} that the recorded commit does not have:", self::commits(commits.ahead)),
            (0, 1..) => format!(
                "{} the recorded commit has that {} does not:",
                self::commits(commits.behind),
                if staged { "the staged one" } else { "the checkout" }
            ),
            _ => format!("{} only {side}, then {} only recorded:", self::commits(commits.ahead), group(commits.behind)),
        };
        let more = commits.ahead.saturating_sub(commits.ahead_commits.len())
            + commits.behind.saturating_sub(commits.behind_commits.len());
        self.detail.more_text = if more > 0 { format!("and {} more", group(more)) } else { String::new() };
        let mut warnings = Vec::with_capacity(2);
        match self.target_unreferenced {
            Some(Some(lost)) if lost > 0 => warnings.push(format!(
                "{} checked out in {name} {} on no branch: checking out the recorded commit leaves {} behind.",
                self::commits(lost),
                if lost == 1 { "is" } else { "are" },
                if lost == 1 { "it" } else { "them" }
            )),
            // An unreadable count must not read as "none would be lost".
            Some(None) => warnings.push(format!(
                "The commits checked out in {name} that are on no branch could not be counted: moving away from them \
                 may leave some behind. Git's reflog keeps them for a while."
            )),
            _ => {}
        }
        if !same && commits.to_on_remote == Some(false) && commits.ahead > 0 {
            warnings.push(format!(
                "{at} is on no remote branch of {name} yet. Push it from {name} before you push a commit that \
                 records it, or others can't check it out."
            ));
        }
        self.detail.warning = warnings.join(" ");
    }

    fn clear(&mut self, summary: &str) {
        self.target_commits = None;
        self.target_unreferenced = None;
        let detail = &mut self.detail;
        detail.name.clear();
        detail.path_text.clear();
        detail.subtitle.clear();
        detail.range_text.clear();
        detail.from = None;
        detail.to = None;
        detail.commits = Vec::new();
        detail.distance_text.clear();
        detail.more_text.clear();
        detail.inside_text.clear();
        detail.warning.clear();
        detail.loading_text.clear();
        detail.show_stage_pointer = false;
        detail.show_check_out_recorded = false;
        detail.show_pull_latest = false;
        detail.show_initialize = false;
        detail.show_open = false;
        detail.stage_pointer_is_primary = false;
        detail.open_is_primary = false;
        detail.summary = summary.to_string();
    }
}

fn line(label: &str, commit: Option<&Commit>, missing: bool) -> Option<SubmoduleCommitLine> {
    match commit {
        None if missing => Some(SubmoduleCommitLine {
            label: label.to_string(),
            short_id: String::new(),
            subject: "Not in this submodule's repository (not fetched)".to_string(),
            commit: None,
        }),
        None => None,
        Some(commit) => {
            let item = CommitItem::new(commit.clone());
            Some(SubmoduleCommitLine {
                label: label.to_string(),
                short_id: commit.short_id().to_string(),
                subject: item.subject.to_string(),
                commit: Some(Arc::new(item)),
            })
        }
    }
}

fn option_ptr_eq<T>(a: Option<&Arc<T>>, b: Option<&Arc<T>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}
