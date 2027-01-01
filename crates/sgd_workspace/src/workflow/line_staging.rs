//! Line staging: the lines of the Changes comparison picked for staging (or unstaging), and the rules that say which
//! lines can be picked. New in the Rust edition: the C# app stages whole files only. The commands and the write are
//! `ChangesActions`'; Git's side is `sgd_core::Git::apply_lines`.
//!
//! The selection is a set of source rows of the shown `sgd_model::Document`, kept as a bitset so the drawn diff tests
//! one bit per visible row and nothing is allocated until the first line is picked. It belongs to that document: a
//! re-read of the same file keeps the picked lines whose side, number and text are unchanged; any other document
//! clears it. In Split and Stacked each gutter picks only its own side of a replacement. A single picked
//! source row stays picked across layout changes, including in Unified where the two sides are separate rows.
//!
//! A hunk is what the comparison shows between two collapsed-context bands (all of the file with full context on).
//! Hunks are counted the same way in every layout: the bands sit between the same rows.
//!
//! Lines cannot be picked in a conflict, a binary file, a submodule, a link, a file over the comparison's size limit,
//! with whitespace ignored, or in a file Git filters or converts for comparison (`Git::line_staging_blocker`, asked
//! on a worker when the first line of a document is picked); `action` says why.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use gpui::{AppContext as _, Context, Entity, EventEmitter, SharedString, Subscription, Task};
use sgd_core::{DiffKind, LinePick, PickedLine, WriteKind};
use sgd_model::{Document, FILLER, Layout, RowKind, Status};

use crate::operations::OperationError;

use super::{ComparisonDocument, ComparisonEvent, ComparisonWorkflow, WorkspaceController};

/// What the picked lines of the shown comparison can be given to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineAction {
    /// An unstaged comparison (a modified, new or deleted file): its lines are staged.
    Stage,
    /// A staged comparison: its lines are unstaged.
    Unstage,
}

/// A line-staging event for the owner (`ChangesActions` puts it in the status row).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineStagingEvent {
    /// The file turned out to be one whose lines cannot be staged (a filter or `textconv`): the selection was cleared.
    Blocked(String),
}

/// Staged status belongs to the index. It is separate from the user's pending line picks.
/// In a partial comparison, the old side and shared context refer to the index.
#[derive(Clone, Default)]
pub enum StagedLines {
    #[default]
    None,
    Index,
    Partial(Arc<[u64]>),
}

impl StagedLines {
    pub fn contains(&self, id: u32, changed: bool) -> bool {
        match self {
            Self::None => false,
            Self::Index => changed,
            Self::Partial(words) => bit(words, id),
        }
    }
}

pub struct LineStaging {
    workspace: Entity<WorkspaceController>,
    comparison: Entity<ComparisonWorkflow>,
    shown: Option<ComparisonDocument>,
    staged: StagedLines,
    staged_task: Option<Task<()>>,
    staged_generation: u64,
    action: Result<LineAction, String>,
    /// One bit per source row of the shown document (empty until a line is picked).
    picked: Vec<u64>,
    count: usize,
    /// Changes whenever `picked` does, so a painter's copy is refreshed only then.
    revision: u64,
    /// The selection when a gutter drag started: the drag sets its range on top of it.
    drag_base: Option<(Vec<u64>, usize)>,
    /// The hunk "Stage hunk" acts on: under the pointer, at the keyboard's line or where the menu was opened.
    target_hunk: Option<usize>,
    /// A number press or context-menu invocation in this document. Hover never changes it.
    target_line: Option<u32>,
    /// Why the shown document's file cannot be staged by line (a filter or `textconv`), once asked; the document it was
    /// asked for (its address).
    blocked: Option<(usize, Option<String>)>,
    check: Option<Task<()>>,
    /// What a screen reader hears after a change ("Added line 12 selected. 3 lines selected.").
    announcement: SharedString,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<LineStagingEvent> for LineStaging {}

impl LineStaging {
    pub fn new(
        workspace: Entity<WorkspaceController>,
        comparison: Entity<ComparisonWorkflow>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![cx.subscribe(&comparison, |this, _, event: &ComparisonEvent, cx| {
            if let ComparisonEvent::DocumentChanged { same_file } = event {
                this.sync(*same_file, cx);
            }
        })];
        let mut this = LineStaging {
            workspace,
            comparison,
            shown: None,
            staged: StagedLines::None,
            staged_task: None,
            staged_generation: 0,
            action: Err(String::new()),
            picked: Vec::new(),
            count: 0,
            revision: 0,
            drag_base: None,
            target_hunk: None,
            target_line: None,
            blocked: None,
            check: None,
            announcement: SharedString::default(),
            _subscriptions: subscriptions,
        };
        this.sync(false, cx);
        this
    }

    // ------------------------------------------------------------------ reading

    /// The comparison the selection belongs to.
    pub fn shown(&self) -> Option<&ComparisonDocument> {
        self.shown.as_ref()
    }

    /// What the picked lines can be given to, or why no line of this comparison can be picked.
    pub fn action(&self) -> Result<LineAction, &str> {
        self.action.as_ref().copied().map_err(String::as_str)
    }

    /// Lines can be picked in the shown comparison.
    pub fn enabled(&self) -> bool {
        self.action.is_ok()
    }

    /// The side the shown comparison is on, whether or not its lines can be picked: Unstage for a staged file.
    pub fn side(&self) -> LineAction {
        match self.shown.as_ref().map(|shown| shown.request.kind) {
            Some(DiffKind::Index) => LineAction::Unstage,
            _ => LineAction::Stage,
        }
    }

    /// How many lines are picked.
    pub fn count(&self) -> usize {
        self.count
    }

    /// The picked source rows as bits (64 per word), for a painter that keeps its own copy.
    pub fn picked_words(&self) -> &[u64] {
        &self.picked
    }

    /// Changes whenever the picked lines do.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether the source row `id` is picked (the painter's per-row test).
    pub fn is_picked(&self, id: u32) -> bool {
        id != FILLER && bit(&self.picked, id)
    }

    pub fn target_hunk(&self) -> Option<usize> {
        self.target_hunk
    }

    /// The one line that a number click or the menu's Stage line / Unstage line acts on.
    pub fn target_line(&self) -> Option<u32> {
        self.target_line
    }

    pub fn set_target_line(&mut self, id: Option<u32>, cx: &mut Context<Self>) {
        let target = id.filter(|&id| {
            self.enabled()
                && self.document().is_some_and(|doc| (id as usize) < doc.source_count() && doc.row(id).is_change())
        });
        if target != self.target_line {
            self.target_line = target;
            cx.notify();
        }
    }

    /// The explicit target goes to Git on its own. Leave the checkbox selection for a later write.
    pub fn target_pick(&self) -> LinePick {
        let Some(doc) = self.document() else { return LinePick::default() };
        pick_of(doc, self.target_line.into_iter())
    }

    pub fn announcement(&self) -> &SharedString {
        &self.announcement
    }

    /// "3 lines selected".
    pub fn summary(&self) -> String {
        count_text(self.count, "selected")
    }

    fn document(&self) -> Option<&Arc<Document>> {
        self.shown.as_ref().map(|shown| &shown.document)
    }

    /// Whether `doc` is the document the selection belongs to (the view may still draw an older one).
    pub fn is_for(&self, doc: &Arc<Document>) -> bool {
        self.document().is_some_and(|shown| Arc::ptr_eq(shown, doc))
    }

    /// The pick state of the line in one gutter. A context row, folded band or filler has no switch.
    pub fn line_picked(&self, layout: Layout, pane: usize, row: usize) -> Option<bool> {
        self.action.as_ref().ok()?;
        let id = line_id(self.document()?, layout, pane, row)?;
        Some(self.is_picked(id))
    }

    /// The hunk row `row` of `layout` is in (None on a band).
    pub fn hunk_of(&self, layout: Layout, row: usize) -> Option<usize> {
        let doc = self.document()?;
        if row >= doc.row_count(layout) {
            return None;
        }
        hunk_of(doc.bands(layout), row)
    }

    /// The rows of hunk `hunk` in `layout`.
    pub fn hunk_rows(&self, layout: Layout, hunk: usize) -> Option<Range<usize>> {
        let doc = self.document()?;
        hunk_rows(doc.bands(layout), doc.row_count(layout), hunk)
    }

    /// Snapshot just the source IDs and range at dispatch. The writer copies text on its worker.
    pub(super) fn write_selection(&self, hunk: Option<usize>) -> Option<WriteSelection> {
        match hunk {
            Some(hunk) => self.hunk_rows(Layout::Unified, hunk).map(WriteSelection::Hunk),
            None if self.count > 0 => Some(WriteSelection::Picked(self.picked.clone(), self.count)),
            _ => None,
        }
    }

    // ------------------------------------------------------------------ changing

    /// Toggles a single added or removed line, even when both share one display row.
    pub fn toggle_line(&mut self, layout: Layout, pane: usize, row: usize, cx: &mut Context<Self>) -> Option<bool> {
        let state = !self.line_picked(layout, pane, row)?;
        self.set_rows(layout, pane, row..row + 1, state, cx);
        Some(state)
    }

    /// Picks (or unpicks) the changed lines of one pane in the given range.
    pub fn set_rows(&mut self, layout: Layout, pane: usize, rows: Range<usize>, state: bool, cx: &mut Context<Self>) {
        let Some(doc) = self.document().cloned().filter(|_| self.action.is_ok()) else { return };
        let before = self.count;
        let changed = self.apply(&doc, layout, pane, rows, state);
        if changed.is_empty() && before == self.count {
            return;
        }
        self.announce(&doc, &changed, state);
        self.revision += 1;
        self.after_pick(cx);
        cx.notify();
    }

    /// A gutter drag starts: the rows it covers are set on top of the selection as it is now.
    pub fn begin_drag(&mut self) {
        self.drag_base = Some((self.picked.clone(), self.count));
    }

    /// The drag covers `rows` now (from where it started to the pointer).
    pub fn drag_to(&mut self, layout: Layout, pane: usize, rows: Range<usize>, state: bool, cx: &mut Context<Self>) {
        let Some((base, count)) = self.drag_base.clone() else {
            self.set_rows(layout, pane, rows, state, cx);
            return;
        };
        let Some(doc) = self.document().cloned().filter(|_| self.action.is_ok()) else { return };
        self.picked = base;
        self.count = count;
        let changed = self.apply(&doc, layout, pane, rows, state);
        self.announce(&doc, &changed, state);
        self.revision += 1;
        self.after_pick(cx);
        cx.notify();
    }

    pub fn end_drag(&mut self) {
        self.drag_base = None;
    }

    /// Unpicks everything.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if self.count == 0 && self.picked.is_empty() {
            return;
        }
        self.picked.clear();
        self.count = 0;
        self.revision += 1;
        self.drag_base = None;
        self.announcement = "No lines selected".into();
        cx.notify();
    }

    /// The hunk "Stage hunk" acts on (the view sets it from the pointer, the keyboard line or the menu's place).
    pub fn set_target_hunk(&mut self, hunk: Option<usize>, cx: &mut Context<Self>) {
        if self.target_hunk != hunk {
            self.target_hunk = hunk;
            cx.notify();
        }
    }

    /// Sets the changed lines of `rows` to `state`; returns the source rows that changed.
    fn apply(&mut self, doc: &Document, layout: Layout, pane: usize, rows: Range<usize>, state: bool) -> Vec<u32> {
        if self.picked.is_empty() {
            self.picked = vec![0; doc.source_count().div_ceil(64)];
        }
        let end = rows.end.min(doc.row_count(layout));
        let mut changed = Vec::new();
        for id in (rows.start..end).filter_map(|row| line_id(doc, layout, pane, row)) {
            if bit(&self.picked, id) == state {
                continue;
            }
            set_bit(&mut self.picked, id, state);
            if state {
                self.count += 1;
            } else {
                self.count -= 1;
            }
            changed.push(id);
        }
        changed
    }

    fn announce(&mut self, doc: &Document, changed: &[u32], state: bool) {
        let verb = if state { "selected" } else { "deselected" };
        let what = match changed {
            [] => None,
            [one] => Some(line_name(doc, *one)),
            [first, second] => Some(format!("{} and {}", line_name(doc, *first), line_name(doc, *second))),
            many => Some(count_text(many.len(), "")),
        };
        let total = if self.count == 0 {
            "No lines selected".to_string()
        } else {
            format!("{} in all", count_text(self.count, "selected"))
        };
        self.announcement = match what {
            Some(what) => format!("{}. {total}.", capitalize(&format!("{what} {verb}"))),
            None => format!("{total}."),
        }
        .into();
    }

    /// Moving between gutters moves the focus ring without changing the selection.
    pub fn announce_cursor(&mut self, layout: Layout, pane: usize, row: usize, cx: &mut Context<Self>) {
        let Some(doc) = self.document() else { return };
        let Some(id) = line_id(doc, layout, pane, row) else { return };
        let state = if self.is_picked(id) { "selected" } else { "not selected" };
        self.announcement = format!("{}, {state}.", capitalize(&line_name(doc, id))).into();
        cx.notify();
    }

    /// The first pick in a document asks the engine whether lines of the file can be staged at all (once per document, on a
    /// worker).
    fn after_pick(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = self.document().cloned() else { return };
        let key = Arc::as_ptr(&doc) as usize;
        if self.count == 0 || self.blocked.as_ref().is_some_and(|(checked, _)| *checked == key) || self.check.is_some()
        {
            return;
        }
        let Some(session) = self.workspace.read(cx).session().cloned() else { return };
        let Some(path) = self.shown.as_ref().map(|shown| shown.request.path.clone()) else { return };
        let (git, location) = (session.git.clone(), session.location.clone());
        self.check = Some(cx.spawn(async move |this, cx| {
            let reason = cx
                .background_spawn(crate::threading::caught(async move {
                    git.line_staging_blocker(&location, &path).ok().flatten()
                }))
                .await;
            this.update(cx, |this, cx| {
                this.check = None;
                // A check that panicked does not say "nothing blocks": lines cannot be picked, and the reason is the error.
                let reason = reason.unwrap_or_else(|error| Some(OperationError::headline(&error.to_string())));
                this.blocked = Some((key, reason.clone()));
                if let Some(reason) = reason.filter(|_| this.document().is_some_and(|d| Arc::as_ptr(d) as usize == key))
                {
                    this.block(reason, cx);
                }
            })
            .ok();
        }));
    }

    /// Lines of this document cannot be picked, and `reason` says why.
    fn block(&mut self, reason: String, cx: &mut Context<Self>) {
        self.action = Err(reason.clone());
        self.picked.clear();
        self.count = 0;
        self.revision += 1;
        self.drag_base = None;
        self.announcement = reason.clone().into();
        cx.emit(LineStagingEvent::Blocked(reason));
        cx.notify();
    }

    pub fn staged_lines(&self) -> &StagedLines {
        &self.staged
    }

    pub fn reading_staged_lines(&self) -> bool {
        self.staged_task.is_some()
    }

    fn update_staged_lines(&mut self, cx: &mut Context<Self>) {
        self.staged_task = None;
        self.staged_generation += 1;
        self.staged = StagedLines::None;
        let Some(shown) = self.shown.as_ref().filter(|s| s.has_rows()) else { return };
        if shown.request.kind == DiffKind::Index {
            self.staged = StagedLines::Index;
            return;
        }
        if shown.request.kind != DiffKind::Worktree {
            return;
        }
        // Only a file present in both lists needs another patch. Don't scan the entire file list.
        let workspace = self.workspace.read(cx);
        let Some(session) = workspace.session() else { return };
        let Some(file) = workspace.changes().read(cx).selected() else { return };
        if file.path != shown.request.path || !file.change.as_ref().is_some_and(|c| c.is_staged()) {
            return;
        }
        let (git, checkout) = (session.git.clone(), session.location.clone());
        let shown = shown.clone();
        let generation = self.staged_generation;
        self.staged = StagedLines::Partial(Arc::default());
        self.staged_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
            let marks = cx
                .background_spawn(crate::threading::caught(async move {
                    use crate::comparison::ComparisonService;
                    let mut request = shown.request;
                    request.kind = DiffKind::Index;
                    request.full_context = false;
                    request.ignore_whitespace = false;
                    let stamp = ComparisonService::read_stamp(&checkout, &request, None);
                    let patch = git.patch(&checkout, &request).ok()?;
                    if stamp != ComparisonService::read_stamp(&checkout, &request, None) {
                        return None;
                    }
                    // A staged addition has a NEW index line number. The same line has an OLD
                    // number in index -> worktree, even when the working file changed it again.
                    let added: HashSet<_> = patch
                        .iter()
                        .filter(|line| line.kind == sgd_core::PatchLineKind::Added)
                        .filter_map(|line| line.new_line)
                        .collect();
                    let doc = &shown.document;
                    let mut words = vec![0; doc.source_count().div_ceil(64)];
                    for id in 0..doc.source_count() as u32 {
                        if added.contains(&doc.row(id).old_line()) {
                            set_bit(&mut words, id, true);
                        }
                    }
                    Some(Arc::<[u64]>::from(words))
                }))
                .await;
            this.update(cx, |this, cx| {
                if generation == this.staged_generation {
                    this.staged_task = None;
                    match marks {
                        Ok(Some(words)) => this.staged = StagedLines::Partial(words),
                        Ok(None) => {}
                        // A read that panicked does not say that nothing of the file is staged: no line can be picked.
                        Err(error) => this.block(OperationError::headline(&error.to_string()), cx),
                    }
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// The comparison shows another document: a re-read of the same file keeps the lines that are still there.
    fn sync(&mut self, same_file: bool, cx: &mut Context<Self>) {
        let shown = self.comparison.read(cx).document().cloned();
        let same_document = match (&self.shown, &shown) {
            (Some(old), Some(new)) => Arc::ptr_eq(&old.document, &new.document) && old.request == new.request,
            (None, None) => true,
            _ => false,
        };
        if same_document {
            return;
        }
        let old = std::mem::replace(&mut self.shown, shown);
        let (old_picked, old_count) = (std::mem::take(&mut self.picked), std::mem::take(&mut self.count));
        self.revision += 1;
        self.drag_base = None;
        self.target_hunk = None;
        self.target_line = None;
        self.check = None;
        self.action = match &self.shown {
            Some(shown) => match self.workspace.read(cx).write_blocked(WriteKind::StageLines) {
                Some(reason) => Err(reason),
                None => action_for(shown),
            },
            None => Err(String::new()),
        };
        // A filter found for the same file stays known across its re-reads.
        let blocked = match (&old, &self.shown, self.blocked.take()) {
            (Some(old), Some(new), Some((_, reason))) if old.request.path == new.request.path => Some(reason),
            _ => None,
        };
        if let (Some(Some(reason)), Ok(_)) = (&blocked, &self.action) {
            self.action = Err(reason.clone());
        }
        if let (Some(reason), Some(new)) = (blocked, &self.shown) {
            self.blocked = Some((Arc::as_ptr(&new.document) as usize, reason));
        }
        if same_file
            && old_count > 0
            && self.action.is_ok()
            && let (Some(old), Some(new)) = (&old, self.shown.clone())
        {
            self.picked = remap(&old.document, &old_picked, &new.document);
            self.count = self.picked.iter().map(|word| word.count_ones() as usize).sum();
            if self.count == 0 {
                self.picked.clear();
            }
        }
        self.update_staged_lines(cx);
        if old_count > 0 && self.count == 0 {
            self.announcement = "No lines selected".into();
        }
        cx.notify();
    }
}

// ---------------------------------------------------------------------- rules (pure)

/// Whether the lines of `shown` can be picked, and for what; otherwise why not.
pub fn action_for(shown: &ComparisonDocument) -> Result<LineAction, String> {
    let request = &shown.request;
    let action = match request.kind {
        DiffKind::Worktree | DiffKind::Untracked => LineAction::Stage,
        DiffKind::Index => LineAction::Unstage,
        DiffKind::Conflict => return Err("Resolve the conflict first: a conflicted file is staged whole".into()),
        DiffKind::Commit => return Err("Only changes in this checkout can be staged".into()),
    };
    let doc = &shown.document;
    let header = &doc.header;
    if header.is_submodule {
        return Err("A submodule is staged whole".into());
    }
    if header.is_binary || doc.message.as_deref() == Some("Binary file changed") {
        return Err("A binary file is staged whole".into());
    }
    if header.is_symlink {
        return Err("A symbolic link is staged whole".into());
    }
    match doc.status() {
        Status::TooLarge => return Err("This file is too large to stage line by line".into()),
        Status::Failed => return Err("The comparison could not be read".into()),
        Status::Complete => {}
    }
    if request.ignore_whitespace {
        let verb = if action == LineAction::Stage { "stage" } else { "unstage" };
        return Err(format!("Turn off Ignore whitespace changes to {verb} single lines"));
    }
    if !shown.has_rows() || doc.additions + doc.removals == 0 {
        return Err("This change has no lines to stage".into());
    }
    Ok(action)
}

/// The changed source row at one line number, or None for a missing pane, filler, band or context.
pub fn line_id(doc: &Document, layout: Layout, pane: usize, row: usize) -> Option<u32> {
    if pane > 1 || (layout == Layout::Unified && pane != 0) {
        return None;
    }
    let id = *doc.pane_rows(layout, pane).get(row)?;
    (id != FILLER && doc.row(id).is_change()).then_some(id)
}

/// Row indexes of the collapsed-context bands of `layout`'s first pane.
pub fn band_rows(doc: &Document, layout: Layout) -> Vec<u32> {
    doc.bands(layout).to_vec()
}

/// An immutable selection for the worker. A direct click leaves the other picks intact.
pub(super) enum WriteSelection {
    One(u32),
    Picked(Vec<u64>, usize),
    Hunk(Range<usize>),
}

impl WriteSelection {
    pub(super) fn collect(self, doc: &Document) -> LinePick {
        match self {
            Self::One(id) => pick_of(doc, std::iter::once(id)),
            Self::Picked(words, _) => pick_of(doc, picked_ids(&words)),
            Self::Hunk(range) => {
                let rows = &doc.pane_rows(Layout::Unified, 0)[range];
                pick_of(doc, rows.iter().copied().filter(|&id| id != FILLER && doc.row(id).is_change()))
            }
        }
    }
}

/// Iterate only set bits, low to high, preserving source order.
fn picked_ids(words: &[u64]) -> impl Iterator<Item = u32> + '_ {
    words.iter().enumerate().flat_map(|(i, &word)| {
        let mut rest = word;
        std::iter::from_fn(move || {
            if rest == 0 {
                return None;
            }
            let id = (i as u32) * 64 + rest.trailing_zeros();
            rest &= rest - 1;
            Some(id)
        })
    })
}

/// The hunk of row `row` (None on a band itself).
pub fn hunk_of(bands: &[u32], row: usize) -> Option<usize> {
    let before = bands.partition_point(|&band| (band as usize) < row);
    (bands.get(before).is_none_or(|&band| band as usize != row)).then_some(before)
}

/// The rows of hunk `hunk` (between the bands), None past the last.
pub fn hunk_rows(bands: &[u32], row_count: usize, hunk: usize) -> Option<Range<usize>> {
    if hunk > bands.len() || row_count == 0 {
        return None;
    }
    let start = if hunk == 0 { 0 } else { bands[hunk - 1] as usize + 1 };
    let end = bands.get(hunk).map_or(row_count, |&band| band as usize);
    (start < end).then_some(start..end)
}

/// The lines `ids` name, as Git's side wants them (each with the text the comparison shows).
pub fn pick_of(doc: &Document, ids: impl Iterator<Item = u32>) -> LinePick {
    let mut pick = LinePick::default();
    for id in ids {
        let row = doc.row(id);
        let line = |number: u32| PickedLine { number, text: row.text().to_string() };
        match row.kind() {
            RowKind::Removed => pick.removed.push(line(row.old_line())),
            RowKind::Added => pick.added.push(line(row.new_line())),
            _ => {}
        }
    }
    pick
}

/// The picked rows of `old` that `new` has too: same side, same line number, same text.
fn remap(old: &Document, picked: &[u64], new: &Document) -> Vec<u64> {
    let mut out = vec![0u64; new.source_count().div_ceil(64)];
    for id in picked_ids(picked) {
        let original = old.row(id);
        let added = original.is_added();
        let number = |row: sgd_model::Row<'_>| if added { row.new_line() } else { row.old_line() };
        let side = if added { new.new_side() } else { new.old_side() };
        if let Ok(index) = side.binary_search_by_key(&number(original), |&id| number(new.row(id))) {
            let current = new.row(side[index]);
            if current.kind() == original.kind() && current.text() == original.text() {
                set_bit(&mut out, side[index], true);
            }
        }
    }
    out
}

/// "Added line 12", "Removed line 7".
fn line_name(doc: &Document, id: u32) -> String {
    let row = doc.row(id);
    if row.kind() == RowKind::Added {
        format!("added line {}", row.new_line())
    } else {
        format!("removed line {}", row.old_line())
    }
}

/// "1 line selected", "3 lines selected", "No lines selected" (`state` may be empty: "3 lines").
fn count_text(count: usize, state: &str) -> String {
    let text = match count {
        0 => "no lines".to_string(),
        1 => "1 line".to_string(),
        n => format!("{} lines", super::group(n)),
    };
    let text = if state.is_empty() { text } else { format!("{text} {state}") };
    capitalize(&text)
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn bit(words: &[u64], id: u32) -> bool {
    words.get(id as usize / 64).is_some_and(|word| word & (1 << (id % 64)) != 0)
}

fn set_bit(words: &mut [u64], id: u32, state: bool) {
    if let Some(word) = words.get_mut(id as usize / 64) {
        if state {
            *word |= 1 << (id % 64);
        } else {
            *word &= !(1 << (id % 64));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sgd_core::{DiffRequest, PatchLine, PatchLineKind};

    /// A patch of two hunks: line 2 replaced and a line added after it; line 20 removed.
    fn patch() -> Vec<PatchLine> {
        let line = |kind, text: &str, old: Option<u32>, new: Option<u32>| PatchLine {
            text: text.to_string().into(),
            kind,
            old_line: old,
            new_line: new,
        };
        use PatchLineKind::*;
        vec![
            line(Header, "diff --git a/f.txt b/f.txt", None, None),
            line(Header, "--- a/f.txt", None, None),
            line(Header, "+++ b/f.txt", None, None),
            line(Hunk, "@@ -1,4 +1,5 @@", None, None),
            line(Context, " one", Some(1), Some(1)),
            line(Removed, "-two", Some(2), None),
            line(Added, "+TWO", None, Some(2)),
            line(Added, "+\tadded", None, Some(3)),
            line(Context, " three", Some(3), Some(4)),
            line(Context, " four", Some(4), Some(5)),
            line(Hunk, "@@ -17,4 +18,3 @@", None, None),
            line(Context, " seventeen", Some(17), Some(18)),
            line(Context, " eighteen", Some(18), Some(19)),
            line(Context, " nineteen", Some(19), Some(20)),
            line(Removed, "-twenty", Some(20), None),
        ]
    }

    fn shown(kind: DiffKind) -> ComparisonDocument {
        ComparisonDocument {
            document: Arc::new(Document::build(&patch(), sgd_model::MAX_SOURCE_ROWS)),
            request: DiffRequest {
                directory: "C:/checkout".into(),
                path: "f.txt".into(),
                old_path: None,
                kind,
                commit: None,
                parent: None,
                ignore_whitespace: false,
                full_context: false,
            },
        }
    }

    #[test]
    fn unstaged_and_staged_comparisons_say_what_their_lines_do_and_others_say_why_not() {
        assert_eq!(action_for(&shown(DiffKind::Worktree)), Ok(LineAction::Stage));
        assert_eq!(action_for(&shown(DiffKind::Untracked)), Ok(LineAction::Stage));
        assert_eq!(action_for(&shown(DiffKind::Index)), Ok(LineAction::Unstage));
        assert!(action_for(&shown(DiffKind::Conflict)).unwrap_err().contains("conflict"));
        let mut whitespace = shown(DiffKind::Index);
        whitespace.request.ignore_whitespace = true;
        assert_eq!(action_for(&whitespace), Err("Turn off Ignore whitespace changes to unstage single lines".into()));
        let mut binary = shown(DiffKind::Worktree);
        Arc::get_mut(&mut binary.document).unwrap().header.is_binary = true;
        assert_eq!(action_for(&binary), Err("A binary file is staged whole".into()));
        let mut link = shown(DiffKind::Worktree);
        Arc::get_mut(&mut link.document).unwrap().header.is_symlink = true;
        assert_eq!(action_for(&link), Err("A symbolic link is staged whole".into()));
        let too_large = ComparisonDocument {
            document: Arc::new(Document::build(&patch(), 2)),
            request: shown(DiffKind::Worktree).request,
        };
        assert_eq!(action_for(&too_large), Err("This file is too large to stage line by line".into()));
    }

    #[test]
    fn each_gutter_maps_to_one_source_line_across_layouts() {
        let doc = shown(DiffKind::Worktree).document;
        // A replaced pair followed by an addition beside filler.
        let removed = line_id(&doc, Layout::Unified, 0, 1).unwrap();
        let added = line_id(&doc, Layout::Unified, 0, 2).unwrap();
        assert_ne!(removed, added);
        assert_eq!(line_id(&doc, Layout::Unified, 1, 1), None);
        for layout in [Layout::Split, Layout::Stacked] {
            assert_eq!(line_id(&doc, layout, 0, 0), None);
            assert_eq!(line_id(&doc, layout, 0, 1), Some(removed));
            assert_eq!(line_id(&doc, layout, 1, 1), Some(added));
            assert_eq!(line_id(&doc, layout, 0, 2), None);
            assert!(line_id(&doc, layout, 1, 2).is_some());
            assert_eq!(line_id(&doc, layout, 0, doc.row_count(layout)), None);
        }
    }

    #[test]
    fn hunks_are_the_rows_between_the_bands_in_every_layout() {
        let doc = shown(DiffKind::Worktree).document;
        for layout in [Layout::Unified, Layout::Split, Layout::Stacked] {
            let bands = band_rows(&doc, layout);
            assert_eq!(bands.len(), 1, "{layout:?}: one band between the two hunks");
            let rows = doc.row_count(layout);
            let band = bands[0] as usize;
            assert_eq!(hunk_of(&bands, 0), Some(0));
            assert_eq!(hunk_of(&bands, band), None, "the band itself is no hunk");
            assert_eq!(hunk_of(&bands, band + 1), Some(1));
            assert_eq!(hunk_rows(&bands, rows, 0), Some(0..band));
            assert_eq!(hunk_rows(&bands, rows, 1), Some(band + 1..rows));
            assert_eq!(hunk_rows(&bands, rows, 2), None);
        }
        // Full context: no band, the whole file is one hunk.
        assert_eq!(hunk_rows(&[], 7, 0), Some(0..7));
        assert_eq!(hunk_of(&[], 6), Some(0));
    }

    #[test]
    fn a_pick_names_removed_lines_by_old_number_and_added_lines_by_new_number_with_the_shown_text() {
        let doc = shown(DiffKind::Worktree).document;
        let ids: Vec<u32> = (0..doc.source_count() as u32).filter(|&id| doc.row(id).is_change()).collect();
        let pick = pick_of(&doc, ids.into_iter());
        let numbers = |lines: &[PickedLine]| lines.iter().map(|l| (l.number, l.text.clone())).collect::<Vec<_>>();
        assert_eq!(numbers(&pick.removed), [(2, "two".to_string()), (20, "twenty".to_string())]);
        assert_eq!(numbers(&pick.added), [(2, "TWO".to_string()), (3, "    added".to_string())]);
    }

    #[test]
    fn a_reread_keeps_the_lines_that_are_still_there() {
        let old = shown(DiffKind::Worktree).document;
        let mut picked = vec![0u64; 1];
        for id in 0..old.source_count() as u32 {
            if old.row(id).is_change() {
                set_bit(&mut picked, id, true);
            }
        }
        // The re-read lost "twenty" (it was staged elsewhere) and renumbered nothing else.
        let mut lines = patch();
        lines.truncate(lines.len() - 1);
        let new = Document::build(&lines, sgd_model::MAX_SOURCE_ROWS);
        let kept = remap(&old, &picked, &new);
        let kept: Vec<String> = (0..new.source_count() as u32)
            .filter(|&id| bit(&kept, id))
            .map(|id| new.row(id).text().to_string())
            .collect();
        assert_eq!(kept, ["two", "TWO", "    added"]);
    }

    #[test]
    fn counts_read_as_sentences() {
        assert_eq!(count_text(0, "selected"), "No lines selected");
        assert_eq!(count_text(1, "selected"), "1 line selected");
        assert_eq!(count_text(1234, "selected"), "1,234 lines selected");
    }
}
