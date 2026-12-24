//! Port of `Workflow/ChangesWorkflow.cs`.
//!
//! Unstaged and staged lists of the open checkout, the selection (one or more files of one section) and the primary
//! file's comparison. Refreshes keep the row objects (and the very lists) and the selection when nothing changed;
//! after a stage, unstage, commit or undo the selection moves to the next sensible file (`expect_after_write`). UI
//! thread.
//!
//! Deviations: the workflow holds the session and the visibility the controller hands it (`load`, `set_visible`)
//! instead of reading its owner. A selected submodule row is handed to `SubmodulesWorkflow` (`attach_submodules`),
//! which shows its detail, and clears the comparison as in C#; `build_lists_with_inside` merges the submodule scan's
//! answers into the lists. The clean-checkout decision (`OnOpened`) is taken by the controller after `Opened` through
//! `take_opened_clean`.

use std::rc::Rc;
use std::sync::Arc;

use std::collections::{HashMap, HashSet};

use gpui::{AppContext as _, Context, Entity, EventEmitter};
use sgd_core::{Change, DiffKind, DiffRequest, RepositoryLocation, RepositoryStatus};

use super::workspace_controller::unread_empty;
use super::{ChangeSection, ChangeSelection, ComparisonWorkflow, FileItem, SubmodulesWorkflow, WorkspaceSession};
use crate::comparison::ComparisonService;
use crate::shell::ViewState;

/// One list of Changes; the `Arc` is kept when a refresh finds the same rows (the views compare it).
pub type FileList = Arc<Vec<Arc<FileItem>>>;

/// What the next list update after a write selects (C#: `Func<…, ChangeSelection>`).
pub type AfterWrite = Box<dyn FnOnce(&[Arc<FileItem>], &[Arc<FileItem>]) -> ChangeSelection>;

/// C#: `SelectionChanged` and `ListsApplied`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangesEvent {
    /// The selection changed (commands re-evaluate their labels and state).
    SelectionChanged,
    /// New lists were applied (open, refresh, or after a write).
    ListsApplied,
}

/// C#: `ChangesWorkflow`.
pub struct ChangesWorkflow {
    session: Option<Rc<WorkspaceSession>>,
    visible: bool,
    covered: bool,
    unstaged: FileList,
    staged: FileList,
    selection: ChangeSelection,
    after_write: Option<AfterWrite>,
    opened_clean: bool,
    submodules: Option<Entity<SubmodulesWorkflow>>,
    comparison: Entity<ComparisonWorkflow>,
    list_state: Entity<ViewState>,
}

impl EventEmitter<ChangesEvent> for ChangesWorkflow {}

impl ChangesWorkflow {
    /// The comparison's text while no file is selected (also with no changes at all).
    pub const COMPARISON_PLACEHOLDER: &'static str = "Select a file to compare";

    pub fn new(service: Arc<ComparisonService>, cx: &mut Context<Self>) -> Self {
        ChangesWorkflow {
            session: None,
            visible: true,
            covered: false,
            unstaged: FileList::default(),
            staged: FileList::default(),
            selection: ChangeSelection::none(),
            after_write: None,
            opened_clean: false,
            submodules: None,
            comparison: cx.new(|cx| ComparisonWorkflow::new(service, "Select a changed file", cx)),
            list_state: cx.new(|_| ViewState::new()),
        }
    }

    /// The workflow that shows a selected submodule row's detail (the controller hands it over once).
    pub fn attach_submodules(&mut self, submodules: Entity<SubmodulesWorkflow>) {
        self.submodules = Some(submodules);
    }

    pub fn unstaged(&self) -> &FileList {
        &self.unstaged
    }

    pub fn staged(&self) -> &FileList {
        &self.staged
    }

    pub fn has_unstaged(&self) -> bool {
        !self.unstaged.is_empty()
    }

    pub fn has_staged(&self) -> bool {
        !self.staged.is_empty()
    }

    /// Staged entries in conflict are not in `staged`; this counts conflicts anywhere.
    pub fn has_conflicts(&self) -> bool {
        self.unstaged.iter().any(|item| item.is_conflict())
    }

    /// The selected files of one section; `selected` is the one whose comparison is shown.
    pub fn selection(&self) -> &ChangeSelection {
        &self.selection
    }

    pub fn selected(&self) -> Option<&Arc<FileItem>> {
        self.selection.primary()
    }

    /// One file is selected and it has a conflict: the conflict tools show under the lists.
    pub fn selected_is_conflict(&self) -> bool {
        self.selection.count() == 1 && self.selected().is_some_and(|item| item.is_conflict())
    }

    pub fn comparison(&self) -> &Entity<ComparisonWorkflow> {
        &self.comparison
    }

    pub fn count(&self) -> usize {
        self.unstaged.len() + self.staged.len()
    }

    /// Empty, loading and error message for the lists.
    pub fn list_state(&self) -> &Entity<ViewState> {
        &self.list_state
    }

    pub fn list_of(&self, section: ChangeSection) -> &FileList {
        match section {
            ChangeSection::Staged => &self.staged,
            ChangeSection::Unstaged => &self.unstaged,
        }
    }

    /// The lists of a status (off the UI thread). C#: `BuildLists`.
    pub fn build_lists(status: &RepositoryStatus) -> (Vec<Arc<FileItem>>, Vec<Arc<FileItem>>) {
        let unstaged = status
            .changes
            .iter()
            .filter(|change| change.is_unstaged())
            .map(|change| Arc::new(FileItem::from_change(change, false)))
            .collect();
        let staged = status
            .changes
            .iter()
            .filter(|change| change.is_staged() && !change.is_unmerged)
            .map(|change| Arc::new(FileItem::from_change(change, true)))
            .collect();
        (unstaged, staged)
    }

    /// The lists with the submodules known to have changes inside (`SubmoduleScan`), as Git's recursive status lists
    /// them: the submodule's row gains the caption, and one that is not a change of its own appears as Modified.
    /// `inside_counts`: how many changes each read submodule has inside (the rows say "2 changed inside"). C#: the
    /// `BuildLists` overload with `changedInside`.
    pub fn build_lists_with_inside(
        status: &RepositoryStatus,
        changed_inside: &HashSet<String>,
        inside_counts: &HashMap<String, usize>,
        unknown_inside: &HashSet<String>,
    ) -> (Vec<Arc<FileItem>>, Vec<Arc<FileItem>>) {
        if changed_inside.is_empty() || status.submodule_content {
            // The status itself says which submodules changed inside: no counts either.
            return Self::build_lists(status);
        }
        let merged = Self::with_changed_inside(&status.changes, changed_inside);
        let unstaged = merged
            .iter()
            .filter(|change| change.is_unstaged())
            .map(|change| {
                let count = (change.changed_inside).then(|| inside_counts.get(&change.path)).flatten();
                // a count that failed is not a count: the row says the changes inside are not known
                let count = match count {
                    None if unknown_inside.contains(&change.path) => Some(FileItem::INSIDE_UNKNOWN),
                    other => other.map(|count| *count as i32),
                };
                Arc::new(FileItem::from_change_with_inside(change, false, count))
            })
            .collect();
        let staged = merged
            .iter()
            .filter(|change| change.is_staged() && !change.is_unmerged)
            .map(|change| Arc::new(FileItem::from_change(change, true)))
            .collect();
        (unstaged, staged)
    }

    /// Merges the submodules known to have changes inside into `changes`: tracked entries come first in path order,
    /// untracked ones after them (porcelain v2). C#: `WithChangedInside`.
    pub fn with_changed_inside(changes: &[Change], changed_inside: &HashSet<String>) -> Vec<Change> {
        let inside_only = |path: &str| Change {
            path: path.to_string(),
            old_path: None,
            index_code: '.',
            worktree_code: 'M',
            is_untracked: false,
            is_unmerged: false,
            is_submodule: true,
            changed_inside: true,
            commit_moved: false,
            head_object: None,
            index_object: None,
        };
        let mut merged = Vec::with_capacity(changes.len() + changed_inside.len());
        let mut missing: std::collections::BTreeSet<&str> = changed_inside.iter().map(String::as_str).collect();
        for change in changes {
            while let Some(first) = missing.first().copied() {
                if !(change.is_untracked || first < change.path.as_str()) {
                    break;
                }
                merged.push(inside_only(first));
                missing.remove(first);
            }
            if change.is_submodule && !change.is_untracked && missing.remove(change.path.as_str()) {
                merged.push(Change {
                    changed_inside: true,
                    worktree_code: if change.worktree_code == '.' { 'M' } else { change.worktree_code },
                    ..change.clone()
                });
            } else {
                merged.push(change.clone());
            }
        }
        merged.extend(missing.into_iter().map(inside_only));
        merged
    }

    pub fn show_opening_state(&mut self, cx: &mut Context<Self>) {
        self.list_state.update(cx, |state, cx| state.show_loading("Reading changes…", cx));
    }

    pub fn show_welcome_state(&mut self, cx: &mut Context<Self>) {
        self.list_state.update(cx, |state, cx| state.show_content(cx));
    }

    /// The Changes view is shown (C#: `_owner.View == Changes && !_owner.Stashes.IsOpen`); hidden, the comparison is
    /// revalidated when the lists show again (`reveal`).
    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    /// The stash pane covers the lists (it is open): the comparison is left alone until `reveal`.
    pub fn set_covered(&mut self, covered: bool) {
        self.covered = covered;
    }

    /// The checkout was closed.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.session = None;
        self.load(None, Vec::new(), Vec::new(), false, true, cx);
        self.show_welcome_state(cx);
    }

    /// `replaced`: a different checkout was opened, so the previous selection does not carry over.
    pub fn load(
        &mut self,
        session: Option<Rc<WorkspaceSession>>,
        unstaged: Vec<Arc<FileItem>>,
        staged: Vec<Arc<FileItem>>,
        select_first: bool,
        replaced: bool,
        cx: &mut Context<Self>,
    ) {
        self.load_with(session, unstaged, staged, select_first, replaced, false, cx);
    }

    /// Only the submodule scan's answers changed (a refresh of the same status): a selection a write is waiting to
    /// make stays pending for the write's own refresh. C#: `Load(..., captionsOnly: true)`.
    pub fn load_captions(
        &mut self,
        session: Option<Rc<WorkspaceSession>>,
        unstaged: Vec<Arc<FileItem>>,
        staged: Vec<Arc<FileItem>>,
        select_first: bool,
        cx: &mut Context<Self>,
    ) {
        self.load_with(session, unstaged, staged, select_first, false, true, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn load_with(
        &mut self,
        session: Option<Rc<WorkspaceSession>>,
        unstaged: Vec<Arc<FileItem>>,
        staged: Vec<Arc<FileItem>>,
        select_first: bool,
        replaced: bool,
        captions_only: bool,
        cx: &mut Context<Self>,
    ) {
        if session.is_some() {
            self.session = session;
        }
        let previous = if replaced { ChangeSelection::none() } else { self.selection.clone() };
        let had_changes = self.count() > 0;
        // Keep the row objects (and the list itself) the lists already show when a refresh did not change them.
        let (unstaged, staged) =
            if replaced { (unstaged, staged) } else { (reuse(&self.unstaged, unstaged), reuse(&self.staged, staged)) };
        if !same_items(&self.unstaged, &unstaged) {
            self.unstaged = Arc::new(unstaged);
            cx.notify();
        }
        if !same_items(&self.staged, &staged) {
            self.staged = Arc::new(staged);
            cx.notify();
        }
        let refused = self.session.as_ref().and_then(|session| session.status.refused.clone());
        if let Some(reason) = refused.filter(|_| self.count() == 0) {
            // The status was refused: the checkout is open (History and the branches work), and this says why the
            // list is not there instead of saying the checkout has no changes.
            self.list_state.update(cx, |state, cx| state.show_error(reason, None, None, cx));
        } else if self.count() == 0 {
            // "No changes" must not be said of files the status could not read.
            let unread = self.session.as_ref().and_then(|session| unread_empty(&session.status));
            let text = unread.unwrap_or_else(|| "No changes in this checkout".to_string());
            self.list_state.update(cx, |state, cx| state.show_empty(text, None, None, cx));
        } else {
            self.list_state.update(cx, |state, cx| state.show_content(cx));
        }
        let first = ChangeSelection::single(self.unstaged.first().or(self.staged.first()));
        let next = if replaced {
            self.after_write = None;
            self.opened_clean = select_first && first.is_empty();
            if select_first { first } else { ChangeSelection::none() }
        } else if let Some(intent) = self.after_write.take_if(|_| !captions_only) {
            intent(&self.unstaged, &self.staged)
        } else if !previous.is_empty() {
            let restored = ChangeSelection::restore(&previous, &self.unstaged, &self.staged);
            if restored.is_empty() && select_first { first } else { restored }
        } else if select_first && !had_changes {
            // A selection the user cleared stays cleared; changes appearing in a clean checkout select the first.
            first
        } else {
            ChangeSelection::none()
        };
        self.set_selection_value(next, cx);
        self.show_selection(cx);
        cx.emit(ChangesEvent::ListsApplied);
    }

    fn set_selection_value(&mut self, selection: ChangeSelection, cx: &mut Context<Self>) {
        if self.selection == selection {
            return;
        }
        self.selection = selection;
        cx.emit(ChangesEvent::SelectionChanged);
        cx.notify();
    }

    /// Selects one file (or nothing) and shows its comparison.
    pub fn select(&mut self, item: Option<&Arc<FileItem>>, cx: &mut Context<Self>) {
        self.set_selection(ChangeSelection::single(item), cx);
    }

    /// The user changed the selection (lists, keyboard, section menu). It wins over any pending automatic selection,
    /// so a choice made while Git is reading is respected.
    pub fn set_selection(&mut self, selection: ChangeSelection, cx: &mut Context<Self>) {
        self.after_write = None;
        self.opened_clean = false;
        let changed = !option_ptr_eq(selection.primary(), self.selection.primary());
        self.set_selection_value(selection, cx);
        if changed {
            self.show_selection(cx);
        }
    }

    pub fn select_all(&mut self, section: ChangeSection, cx: &mut Context<Self>) {
        let selection = ChangeSelection::all(section, &self.list_of(section).clone(), &self.selection);
        self.set_selection(selection, cx);
    }

    pub fn clear_selection(&mut self, section: ChangeSection, cx: &mut Context<Self>) {
        if self.selection.section() == section {
            self.set_selection(ChangeSelection::none(), cx);
        }
    }

    pub fn invert_selection(&mut self, section: ChangeSection, cx: &mut Context<Self>) {
        let selection = ChangeSelection::invert(section, &self.list_of(section).clone(), &self.selection);
        self.set_selection(selection, cx);
    }

    /// The next list update after a write picks the selection with `intent` (cleared if the user selects something
    /// first).
    pub fn expect_after_write(&mut self, intent: AfterWrite) {
        self.after_write = Some(intent);
    }

    /// Called when the Changes view becomes visible again: revalidates the shown comparison.
    pub fn reveal(&mut self, cx: &mut Context<Self>) {
        self.show_selection(cx);
    }

    /// The user chose a place in the Changes tab: a clean checkout no longer switches to History by itself.
    pub fn keep_view(&mut self) {
        self.opened_clean = false;
    }

    /// The last open found a clean checkout and nothing happened since (C#: `OnOpened`'s condition); asking clears it.
    pub fn take_opened_clean(&mut self) -> bool {
        std::mem::take(&mut self.opened_clean)
    }

    /// Like `take_opened_clean`, without clearing it (the decision waits for the submodule scan).
    pub fn opened_clean_pending(&self) -> bool {
        self.opened_clean
    }

    pub fn request_for(&self, item: Option<&FileItem>) -> Option<DiffRequest> {
        Self::request_in(item, &self.session.as_ref()?.location)
    }

    /// C#: the static `RequestFor`.
    pub fn request_in(item: Option<&FileItem>, location: &RepositoryLocation) -> Option<DiffRequest> {
        let item = item?;
        let change = item.change.as_ref()?;
        let directory = location.worktree_path.clone()?;
        // A conflicted file compares this side (HEAD) with the working file: the conflict markers are added lines.
        let kind = if change.is_unmerged {
            DiffKind::Conflict
        } else if item.staged {
            DiffKind::Index
        } else if change.is_untracked {
            DiffKind::Untracked
        } else {
            DiffKind::Worktree
        };
        Some(DiffRequest {
            directory,
            path: change.path.clone(),
            old_path: change.old_path.clone(),
            kind,
            commit: None,
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        })
    }

    fn show_selection(&mut self, cx: &mut Context<Self>) {
        // Hidden behind History: the comparison is revalidated when the lists show again (`reveal`).
        if !self.visible || self.covered {
            return;
        }
        let selected = self.selected().cloned();
        // A submodule has no text to compare: its commits show in the comparison area instead (Git's raw "Subproject
        // commit <id>-dirty" lines said nothing useful).
        if let Some(submodules) = self.submodules.clone() {
            let (row, unstaged) = (selected.clone(), self.unstaged.clone());
            submodules.update(cx, |submodules, cx| submodules.show_row(row, unstaged, cx));
        }
        if selected.as_ref().is_some_and(|item| item.is_submodule()) {
            self.comparison.update(cx, |comparison, cx| comparison.clear(Self::COMPARISON_PLACEHOLDER, cx));
            return;
        }
        let request = self.request_for(selected.as_deref());
        match (self.session.clone(), request) {
            (Some(session), Some(request)) => {
                let conflict = selected.and_then(|item| item.conflict.clone());
                self.comparison.update(cx, |comparison, cx| {
                    comparison.show(
                        session.git.clone(),
                        session.location.clone(),
                        request,
                        session.status.head.clone(),
                        conflict,
                        cx,
                    )
                });
            }
            // The lists say "No changes in this checkout"; the comparison stays quiet (one muted line).
            _ => self.comparison.update(cx, |comparison, cx| comparison.clear(Self::COMPARISON_PLACEHOLDER, cx)),
        }
    }
}

fn option_ptr_eq(a: Option<&Arc<FileItem>>, b: Option<&Arc<FileItem>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

fn same_items(shown: &FileList, read: &[Arc<FileItem>]) -> bool {
    shown.len() == read.len() && shown.iter().zip(read).all(|(a, b)| Arc::ptr_eq(a, b))
}

/// Keeps the row objects a list shows for rows that are the same file in the same state.
fn reuse(shown: &FileList, mut read: Vec<Arc<FileItem>>) -> Vec<Arc<FileItem>> {
    if shown.is_empty() {
        return read;
    }
    let mut by_path: std::collections::HashMap<&str, &Arc<FileItem>> = std::collections::HashMap::new();
    for item in shown.iter() {
        by_path.entry(item.path.as_str()).or_insert(item);
    }
    for slot in read.iter_mut() {
        if let Some(existing) = by_path.get(slot.path.as_str())
            && existing.same_as(slot)
        {
            *slot = (*existing).clone();
        }
    }
    read
}
