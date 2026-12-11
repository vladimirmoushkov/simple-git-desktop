//! Port of `Workflow/StashWorkflow.cs`, without the stash's files and comparison: the repository's stash list read
//! after an open and after every refresh (stashes belong to the repository, so one made in another worktree or a
//! terminal shows after a refresh, off the first-frame path), the rows (`StashItem`), and the page the Changes tab is on
//! (its own lists, the stash list, or one stash) with the open stash, which `StashActions` apply and delete.
//!
//! Deviations:
//! - A stash's files, `FilesState`, `SelectFile` and the stash comparison are a later port (the stash pane's views).
//!   `open_stash` therefore only opens the page.
//! - `open_list`, `open_stash`, `back` and `close` are state only. In C# they also switch the view to Changes, close
//!   the submodule list, clear the stash comparison and reveal the Changes comparison; the caller does that (the
//!   stash pane's later port wires it at the shell).
//! - The list read has no operation of its own and no stamp cache yet (Core has no `ReadStashStamp`), as before.
//! - A stash whose time Core could not read (`i64::MIN`) shows "unknown date".

use std::rc::Rc;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use gpui::{AppContext as _, Context, EventEmitter, SharedString, Task};
use sgd_core::StashEntry;

use super::WorkspaceSession;
use crate::formatting::RelativeTimeFormatter;
use crate::settings::PathKeys;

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
    pub relative_date: SharedString,
    /// The absolute local date and time; also the row's accessible help text.
    pub absolute_date: SharedString,
    /// The row's tooltip, three lines: the message, the absolute local date, "On main · stash@{0}".
    pub tooltip: SharedString,
}

impl StashItem {
    pub const WORK_IN_PROGRESS: &'static str = "Work in progress";

    pub fn new(entry: StashEntry, current_branch: Option<&str>, now: DateTime<Utc>) -> StashItem {
        let title = if entry.is_work_in_progress || entry.message.trim().is_empty() {
            Self::WORK_IN_PROGRESS.to_string()
        } else {
            entry.message.trim().to_string()
        };
        let branch_text = entry.branch.clone().unwrap_or_else(|| "detached HEAD".to_string());
        let is_current_branch = entry.branch.is_some() && entry.branch.as_deref() == current_branch;
        let (relative_date, absolute_date) = match DateTime::from_timestamp(entry.created, 0) {
            Some(created) => {
                (RelativeTimeFormatter::relative_at(&created, &now), RelativeTimeFormatter::absolute(&created))
            }
            None => ("unknown date".to_string(), "unknown date".to_string()),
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
            relative_date: relative_date.into(),
            absolute_date: absolute_date.into(),
            tooltip: tooltip.into(),
        }
    }

    /// `stash@{n}`.
    pub fn name(&self) -> String {
        self.entry.name()
    }

    /// What a screen reader says for the row: "Fix the login form, main, this branch, 2 hours ago".
    pub fn accessible_name(&self) -> String {
        format!(
            "{}, {}{}, {}",
            self.title,
            self.branch_text,
            if self.is_current_branch { ", this branch" } else { "" },
            self.relative_date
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

/// C#: `StashWorkflow`.
#[derive(Default)]
pub struct StashWorkflow {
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
    pub fn new() -> Self {
        Self::default()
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

    /// Shows the stash list (the row under the Changes lists). State only: see the module's deviations. Not in a bare
    /// repository.
    pub fn open_list(&mut self, cx: &mut Context<Self>) {
        if !self.has_stashes() || self.session.as_ref().is_none_or(|session| session.location.is_bare) {
            return;
        }
        let keep = self.list_selection.as_ref().filter(|selected| self.items.iter().any(|i| Arc::ptr_eq(i, selected)));
        self.list_selection = keep.or(self.items.first()).cloned();
        self.navigate(StashPage::List, StashNavigation::Open, cx);
    }

    /// Opens one stash. (The stash's files are a later port.)
    pub fn open_stash(&mut self, item: &Arc<StashItem>, cx: &mut Context<Self>) {
        if self.session.is_none() || !self.items.iter().any(|known| Arc::ptr_eq(known, item)) {
            return;
        }
        self.list_selection = Some(item.clone());
        if self.shown.as_ref().is_none_or(|shown| !Arc::ptr_eq(shown, item)) || self.page != StashPage::Detail {
            self.set_shown(Some(item.clone()), cx);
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
        self.set_shown(None, cx);
    }

    fn navigate(&mut self, page: StashPage, how: StashNavigation, cx: &mut Context<Self>) {
        self.last_navigation = Some(how);
        if self.page != page {
            self.page = page;
            cx.emit(StashEvent::PageChanged);
        }
        cx.notify();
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
                .background_spawn(async move { if location.is_bare { Ok(Vec::new()) } else { git.stashes(&location) } })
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
                    // The previous list stays; the next refresh asks again. A background read does not raise an error.
                    Err(error) => log::warn!("reading the stashes failed: {error:#}"),
                }
            })
            .ok();
        }));
    }

    fn apply(&mut self, entries: Vec<StashEntry>, session: &WorkspaceSession, cx: &mut Context<Self>) {
        let branch = session.status.branch.as_deref();
        let now = Utc::now();
        let items: Vec<Arc<StashItem>> = entries
            .into_iter()
            .map(|entry| match self.items.iter().find(|item| item.entry.id == entry.id) {
                Some(existing) if existing.same_as(&entry, branch) => existing.clone(),
                _ => Arc::new(StashItem::new(entry, branch, now)),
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
