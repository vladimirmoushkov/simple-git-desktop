//! The drawn diff: Split (side by side), Stacked and Unified layouts over one `sgd_model::Document`.
//! Ports `Desktop/Controls/DiffView.cs`: gutters with line numbers and +/- marks, added/removed backgrounds, inline
//! word highlights, hatched filler, collapsed-context bands, change marks beside the scrollbar, scrollbars you can
//! drag and click, wheel and keyboard scrolling, and long lines that scroll horizontally in both panes together.
//!
//! Only the visible rows are shaped: text is shaped in 256-character chunks cached per (row, chunk), so a
//! 20,000-character line costs the chunks that are on screen. Nothing here lays out the whole document.
//!
//! The element structure (a custom `Element` that paints into the window and registers mouse listeners during
//! paint) follows Zed's `crates/editor/src/element.rs` at 1ca4abb (GPL-3.0-or-later).
//!
//! Line staging (new; the Changes comparison only, `set_line_staging`): clicking a changed line number stages or
//! unstages that one line. The box and marker toggle a pick. A drag and Shift+click extend a range in the starting
//! gutter. Space picks the keyboard's line (a ring in its gutter). Up and Down move between changed rows,
//! Left and Right between the two sides of a replacement. Enter stages the picked lines, Esc clears them.
//! The hunk under the pointer or the keyboard's
//! line shows a hunk action beside the scrollbar. The painter reads its own copy of the selection bits.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, BorderStyle, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, DispatchPhase, Element, ElementId,
    Entity, EventEmitter, FocusHandle, Focusable, Font, GlobalElementId, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, IntoElement, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, Render, ScrollEvent, ShapedLine, SharedString, Style, Subscription, TextAlign, TextRun, Window,
    canvas, div, fill, font, pattern_slash, point, prelude::*, px, quad, relative, size,
};
use sgd_model::{Document, FILLER, Layout, Row, RowKind};
use sgd_workspace::commands::changes_commands;
use sgd_workspace::comparison::find::Match;
use sgd_workspace::workflow::{LineAction, LineStaging, StagedLines, line_id};

use super::selection::{self, Extend, Selection};
use crate::controls::a11y::{A11y, AccessibleExt as _, LiveSetting};
use crate::kit::ic;
use crate::palette::Palette;
use crate::views::command::{self, BindCommand as _};
use sgd_workspace::syntax::{Class, SharedTokens, TokenSpan};

const LINE_HEIGHT: f32 = 20.0;
const MARKER_WIDTH: f32 = 16.0;
/// A 12 px selection box with a 4 px inset, before the line numbers.
const PICK_WIDTH: f32 = 16.0;
const CODE_PADDING: f32 = 8.0;
const VBAR_WIDTH: f32 = 12.0;
/// Reserved even before hover, so showing the button never shifts text or covers it.
const HUNK_LANE: f32 = 24.0;
const HBAR_HEIGHT: f32 = 10.0;
const RULER_WIDTH: f32 = 4.0;
const RULER_OPACITY: f32 = 0.5;
const CODE_SIZE: f32 = 12.5;
/// Characters per shaped chunk.
const CHUNK: usize = sgd_model::CHARACTER_STEP;
const MAX_CACHED_LINES: usize = 4000;

/// Events of the drawn diff, for the pane around it.
#[derive(Debug, Clone)]
pub enum DiffEvent {
    /// The scroll position changed (the change readout follows).
    Viewport,
    /// The first rows of the current document were painted (and presented).
    FirstRows { rows: usize },
    /// A painted frame where the document is complete and its colours are applied (or it gets none).
    Complete,
    /// The scroll position of a painted frame differs from the one before it (emitted after that frame).
    ViewportChanged,
    /// Another line of a whole file is pointed out.
    Marked,
}

/// What the pane runs for a right-click: the window position, the side clicked and whether text is selected.
pub type ContextMenuHandler = Box<dyn Fn(Point<Pixels>, Option<usize>, bool, &mut Window, &mut App)>;

/// One display position in a gutter. Unlike the source id, this position depends on the layout.
#[derive(Clone, Copy, PartialEq)]
struct GutterLine {
    pane: usize,
    row: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Vertical {
        origin: f32,
        start: f32,
    },
    Horizontal {
        origin: f32,
        start: f32,
    },
    /// A drag that extends the text selection.
    Select,
    /// Only a release on this same number writes. Movement turns this into a range selection.
    Number {
        start: GutterLine,
        origin: (f32, f32),
    },
    /// A drag along the gutter that sets the rows from `start` to the pointer to `state` (picked or not).
    Lines {
        start: GutterLine,
        state: bool,
    },
}

/// The picked lines as the last notification of `LineStaging` left them, so painting reads no entity.
#[derive(Default)]
struct LineMarks {
    /// The document they belong to (its address; 0 for none).
    doc: usize,
    enabled: bool,
    picked: Vec<u64>,
    staged: StagedLines,
    /// `LineStaging::revision` of `picked`.
    revision: Option<u64>,
    count: usize,
    target_hunk: Option<usize>,
    action: Option<LineAction>,
    announcement: SharedString,
}

impl LineMarks {
    fn is_picked(&self, id: u32) -> bool {
        id != FILLER && self.picked.get(id as usize / 64).is_some_and(|word| word & (1 << (id % 64)) != 0)
    }
}

/// Where the reader was in the previous comparison of the same file (a refresh keeps the viewport).
#[derive(Clone, Copy)]
struct Restore {
    old_line: u32,
    new_line: u32,
    rows_below_top: usize,
    fraction: f32,
    offset_x: f32,
    selection: Option<SelectionAnchor>,
}

/// A selection as the line numbers of its ends, so a re-read of the same file can put it back (C#: the `Restore`
/// record's `SelectionAnchor` and `SelectionCaret`).
#[derive(Clone, Copy)]
struct SelectionAnchor {
    pane: usize,
    anchor: (u32, u32, usize),
    caret: (u32, u32, usize),
}

#[derive(Clone, Copy)]
struct PaneRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

struct Ruler {
    key: (u32, usize, u64, Layout),
    marks: Vec<(f32, f32, u8)>,
}

/// See `DiffView::probe`.
#[derive(Clone, Copy, Debug, Default)]
pub struct ViewProbe {
    /// (x, y) scroll offsets.
    pub offset: (f32, f32),
    /// (x, y) largest offsets.
    pub max: (f32, f32),
    pub extent_y: f32,
    pub bounds: Option<Bounds<Pixels>>,
    /// The vertical track's centre, from the view's right edge.
    pub track_center_x: f32,
    pub can_next: bool,
}

pub struct DiffView {
    focus: FocusHandle,
    doc: Option<Arc<Document>>,
    doc_id: u64,
    tokens: Option<SharedTokens>,
    /// Colours are expected but have not arrived yet.
    colours_pending: bool,
    signalled_complete: bool,
    painted_offset: (f32, f32),
    layout: Layout,
    offset_x: f32,
    offset_y: f32,
    /// Size of the element at the last paint (before the first paint: a plausible default).
    size: (f32, f32),
    /// Where the last frame painted the view, in window coordinates (for the bench's track clicks).
    window_bounds: Option<Bounds<Pixels>>,
    cw: f32,
    code_font: Option<Font>,
    lines: HashMap<(u32, u32, bool), ShapedLine>,
    numbers: HashMap<u32, ShapedLine>,
    bands: HashMap<String, ShapedLine>,
    tags: HashMap<String, ShapedLine>,
    cached_dark: Option<bool>,
    ruler: Option<Ruler>,
    drag: Drag,
    hover_v: bool,
    hover_h: bool,
    jump: Option<(usize, f32)>,
    restore: Option<Restore>,
    signalled_first: bool,
    selection: Option<Selection>,
    found: Option<Match>,
    on_context_menu: Option<ContextMenuHandler>,
    /// Line staging (the Changes comparison only).
    staging: Option<Entity<LineStaging>>,
    marks: LineMarks,
    /// The row Space picks, drawn with a focus ring in the gutter while the diff has the keyboard.
    line_cursor: Option<GutterLine>,
    /// The keyboard put the line there (Space, Up, Down): only then is its ring drawn, as for every focus ring.
    line_cursor_keyed: bool,
    /// Where Shift+click in the gutter picks from.
    line_anchor: Option<GutterLine>,
    /// The changed row whose gutter the pointer is over (drawn with the hover tint).
    hover_line: Option<GutterLine>,
    /// The number writes one line. The box and marker toggle the selection.
    hover_number: bool,
    hover_staged: bool,
    /// The row under the pointer, any column (its hunk shows the hunk action).
    hover_row: Option<usize>,
    /// Where the hunk action was drawn (window coordinates): a press there is the button's, not the diff's.
    hunk_button: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The whole of one file rather than a comparison: one column of line numbers and no marks.
    whole_file: bool,
    /// The line pointed out in a whole file (its row).
    marked: Option<usize>,
    /// A row to bring into view at the next paint, when the view knows its height.
    reveal: Option<usize>,
    /// A row to have at the top at the next paint.
    start: Option<usize>,
    /// Places marked in a whole file, by row: the row, the first column and the column after the last one.
    highlights: Vec<(usize, usize, usize)>,
    /// Up and Down move the pointed out line, and a click points one out (blame).
    line_keys: bool,
    /// The hitbox of the whole diff in the current frame.
    surface: Option<Hitbox>,
    _lines_observer: Option<Subscription>,
}

impl EventEmitter<DiffEvent> for DiffView {}

impl Focusable for DiffView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl DiffView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        DiffView {
            focus: cx.focus_handle(),
            doc: None,
            doc_id: 0,
            tokens: None,
            colours_pending: false,
            signalled_complete: false,
            painted_offset: (0.0, 0.0),
            layout: Layout::Split,
            offset_x: 0.0,
            offset_y: 0.0,
            size: (900.0, 600.0),
            window_bounds: None,
            cw: 7.5,
            code_font: None,
            lines: HashMap::new(),
            numbers: HashMap::new(),
            bands: HashMap::new(),
            tags: HashMap::new(),
            cached_dark: None,
            ruler: None,
            drag: Drag::None,
            hover_v: false,
            hover_h: false,
            jump: None,
            restore: None,
            signalled_first: false,
            selection: None,
            found: None,
            on_context_menu: None,
            staging: None,
            marks: LineMarks::default(),
            line_cursor: None,
            line_cursor_keyed: false,
            line_anchor: None,
            hover_line: None,
            hover_number: false,
            hover_staged: false,
            hover_row: None,
            hunk_button: Rc::default(),
            whole_file: false,
            marked: None,
            reveal: None,
            start: None,
            highlights: Vec::new(),
            line_keys: false,
            surface: None,
            _lines_observer: None,
        }
    }

    /// Lines of this comparison can be picked for staging (the Changes pane hands its `LineStaging` over).
    pub fn set_line_staging(&mut self, lines: Entity<LineStaging>, cx: &mut Context<Self>) {
        self._lines_observer = Some(cx.observe(&lines, |this, lines, cx| {
            this.sync_marks(&lines, cx);
            cx.notify();
        }));
        self.sync_marks(&lines, cx);
        self.staging = Some(lines);
    }

    fn sync_marks(&mut self, lines: &Entity<LineStaging>, cx: &App) {
        let staging = lines.read(cx);
        let marks = &mut self.marks;
        marks.doc = staging.shown().map_or(0, |shown| Arc::as_ptr(&shown.document) as usize);
        marks.enabled = staging.enabled();
        marks.staged = staging.staged_lines().clone();
        if marks.revision != Some(staging.revision()) {
            marks.revision = Some(staging.revision());
            marks.picked.clear();
            marks.picked.extend_from_slice(staging.picked_words());
        }
        marks.count = staging.count();
        marks.target_hunk = staging.target_hunk();
        marks.action = staging.action().ok();
        marks.announcement = staging.announcement().clone();
    }

    /// Up and Down move the keyboard's line (it was placed with Space or a gutter press).
    pub fn keeps_arrows(&self) -> bool {
        self.line_keys || (self.line_cursor.is_some() && self.staging_on())
    }

    /// Lines of the document on screen can be picked.
    fn staging_on(&self) -> bool {
        self.marks.enabled && self.doc.as_ref().is_some_and(|doc| Arc::as_ptr(doc) as usize == self.marks.doc)
    }

    fn source_line(&self, line: GutterLine) -> Option<u32> {
        line_id(self.doc.as_ref()?, self.layout, line.pane, line.row)
    }

    fn forget_lines(&mut self) {
        self.line_cursor = None;
        self.line_anchor = None;
        self.hover_line = None;
        self.hover_number = false;
        self.hover_staged = false;
        self.hover_row = None;
        if matches!(self.drag, Drag::Lines { .. } | Drag::Number { .. }) {
            self.drag = Drag::None;
        }
    }

    /// Makes this view show whole files: its documents have every line once, unchanged.
    pub fn set_whole_file(&mut self) {
        self.whole_file = true;
        self.layout = Layout::Unified;
    }

    /// Points out a line of a whole file (from 1) and brings it into view; None points out nothing.
    pub fn mark_line(&mut self, line: Option<u32>, cx: &mut Context<Self>) {
        let rows = self.row_count();
        self.marked = line.filter(|_| rows > 0).map(|line| (line.max(1) as usize - 1).min(rows - 1));
        self.reveal = self.marked;
        cx.notify();
    }

    /// Points out `line` again after its file was read once more, wherever the view is scrolled to.
    pub(super) fn keep_mark(&mut self, line: Option<u32>) {
        let rows = self.row_count();
        self.marked = line.filter(|_| rows > 0).map(|line| (line.max(1) as usize - 1).min(rows - 1));
    }

    /// Has `line` of a whole file (from 1) at the top at the next paint.
    pub(super) fn start_at(&mut self, line: u32) {
        self.start = Some(line.max(1) as usize - 1);
    }

    /// The number, in the new file, of the first line on screen that has one.
    pub(super) fn top_new_line(&self) -> Option<u32> {
        let doc = self.doc.as_ref()?;
        let rows = doc.pane_rows(self.layout, if self.layout == Layout::Unified { 0 } else { 1 });
        let top = (self.offset_y / LINE_HEIGHT) as usize;
        rows.iter().skip(top).filter(|&&id| id != FILLER).map(|&id| doc.row(id).new_line()).find(|&line| line > 0)
    }

    /// The pointed out line, from 1.
    pub fn marked_line(&self) -> Option<u32> {
        self.marked.map(|row| row as u32 + 1)
    }

    /// Up and Down move the pointed out line, and a click in the text points its line out.
    pub fn set_line_keys(&mut self, on: bool) {
        self.line_keys = on;
    }

    /// The lines of the document, and the first of them that is wholly on screen (from 1).
    pub fn line_count(&self) -> u32 {
        self.row_count() as u32
    }

    pub fn top_line(&self) -> u32 {
        (self.offset_y / LINE_HEIGHT).ceil() as u32 + 1
    }

    /// Points out `line` (from 1) and scrolls just enough to show it.
    pub fn move_mark_to(&mut self, line: u32, cx: &mut Context<Self>) {
        let rows = self.row_count();
        if rows == 0 {
            return;
        }
        let row = (line.max(1) as usize - 1).min(rows - 1);
        self.marked = Some(row);
        self.reveal_row(row, cx);
        cx.emit(DiffEvent::Marked);
        cx.notify();
    }

    /// Moves the pointed out line by `lines`; without one, the top line on screen is pointed out.
    pub fn move_mark(&mut self, lines: isize, cx: &mut Context<Self>) {
        let to = match self.marked {
            Some(row) => row.saturating_add_signed(lines) as u32 + 1,
            None => self.top_line(),
        };
        self.move_mark_to(to, cx);
    }

    pub fn move_mark_by_page(&mut self, down: bool, cx: &mut Context<Self>) {
        let page = ((self.pane_height(self.content().1) / LINE_HEIGHT) as isize - 1).max(1);
        self.move_mark(if down { page } else { -page }, cx);
    }

    /// Scrolls down by `pixels` (a wheel turned beside the view).
    pub fn scroll_by(&mut self, pixels: f32, cx: &mut Context<Self>) {
        self.scroll_to(self.offset_y + pixels, None, cx);
    }

    /// Marks places of a whole file (sorted by row and column). The first one of the pointed out line is brought into
    /// view with that line.
    pub(super) fn set_highlights(&mut self, highlights: Vec<(usize, usize, usize)>, cx: &mut Context<Self>) {
        self.highlights = highlights;
        if self.highlights_of(self.marked).next().is_some() {
            self.reveal = self.marked;
        }
        cx.notify();
    }

    fn highlights_of(&self, row: Option<usize>) -> impl Iterator<Item = (usize, usize)> + use<'_> {
        let from = row.map_or(self.highlights.len(), |row| self.highlights.partition_point(|mark| mark.0 < row));
        self.highlights[from..].iter().take_while(move |mark| Some(mark.0) == row).map(|mark| (mark.1, mark.2))
    }

    #[cfg(any(test, feature = "selfcheck"))]
    pub(super) fn highlights(&self) -> &[(usize, usize, usize)] {
        &self.highlights
    }

    /// What a right-click does (the pane opens its Copy and Select all menu).
    pub fn set_context_menu_handler(&mut self, handler: ContextMenuHandler) {
        self.on_context_menu = Some(handler);
    }

    /// Whether a document with rows is loaded.
    pub fn has_rows(&self) -> bool {
        self.row_count() > 0
    }

    /// Replaces the document. `same_file`: it is a re-read of the file on screen, so the viewport stays on the line
    /// that was at the top.
    pub fn set_document(&mut self, doc: Option<Arc<Document>>, same_file: bool, cx: &mut Context<Self>) {
        let restore = if same_file { self.restore.take().or_else(|| self.capture()) } else { None };
        self.selection = None;
        self.marked = None;
        self.reveal = None;
        self.start = None;
        self.highlights = Vec::new();
        self.forget_lines();
        self.doc_id += 1;
        self.doc = doc;
        self.tokens = None;
        self.lines.clear();
        self.ruler = None;
        self.jump = None;
        self.signalled_first = false;
        self.signalled_complete = false;
        self.colours_pending = false;
        self.restore = None;
        match (restore, self.doc.is_some()) {
            (Some(restore), true) => {
                self.apply_restore(restore);
            }
            _ => {
                self.offset_x = 0.0;
                self.offset_y = 0.0;
            }
        }
        self.clamp();
        cx.emit(DiffEvent::Viewport);
        cx.notify();
    }

    /// Syntax colours for the document `doc_id` (ignored when the document has moved on).
    pub fn set_tokens(&mut self, doc: &Arc<Document>, tokens: SharedTokens, cx: &mut Context<Self>) {
        if self.doc.as_ref().is_some_and(|current| Arc::ptr_eq(current, doc)) {
            self.tokens = Some(tokens);
            self.colours_pending = false;
            self.lines.clear();
            cx.notify();
        }
    }

    /// Whether colours for the current document are still being prepared.
    pub fn set_colours_pending(&mut self, pending: bool, cx: &mut Context<Self>) {
        if self.colours_pending != pending {
            self.colours_pending = pending;
            cx.notify();
        }
    }

    pub fn set_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        if layout == self.layout || self.whole_file {
            return;
        }
        // Keep the same source line at the top when switching between unified and split.
        let anchor = self.top_source(self.layout);
        self.layout = layout;
        self.selection = None;
        self.forget_lines();
        self.jump = None;
        self.ruler = None;
        if let (Some(anchor), Some(doc)) = (anchor, self.doc.clone()) {
            let rows = doc.pane_rows(layout, 0);
            if let Some(index) = rows.iter().position(|&id| id != FILLER && id >= anchor) {
                self.offset_y = ((index as f32 - 1.0) * LINE_HEIGHT).max(0.0);
            }
        }
        self.clamp();
        cx.emit(DiffEvent::Viewport);
        cx.notify();
    }

    fn top_source(&self, layout: Layout) -> Option<u32> {
        let doc = self.doc.as_ref()?;
        let rows = doc.pane_rows(layout, 0);
        let start = (self.offset_y / LINE_HEIGHT) as usize + 1;
        rows.iter().skip(start).copied().find(|&id| id != FILLER && !doc.row(id).is_note())
    }

    // ----- viewport preservation (a re-read of the same file) -----

    fn capture(&self) -> Option<Restore> {
        let doc = self.doc.clone()?;
        let doc = &doc;
        let rows = doc.pane_rows(self.layout, 0);
        let top = (self.offset_y / LINE_HEIGHT) as usize;
        for (index, &id) in rows.iter().enumerate().take(top + 200).skip(top) {
            if id == FILLER {
                continue;
            }
            let row = doc.row(id);
            if row.old_line() == 0 && row.new_line() == 0 {
                continue;
            }
            return Some(Restore {
                old_line: row.old_line(),
                new_line: row.new_line(),
                rows_below_top: index - top,
                fraction: self.offset_y - top as f32 * LINE_HEIGHT,
                offset_x: self.offset_x,
                selection: self.capture_selection(doc),
            });
        }
        None
    }

    fn apply_restore(&mut self, restore: Restore) {
        let Some(doc) = self.doc.clone() else { return };
        let rows = doc.pane_rows(self.layout, 0);
        for (index, &id) in rows.iter().enumerate() {
            if id == FILLER {
                continue;
            }
            let row = doc.row(id);
            if row.new_line() == 0 && row.old_line() == 0 {
                continue;
            }
            let reached = if restore.new_line > 0 {
                row.new_line() >= restore.new_line
            } else {
                row.old_line() >= restore.old_line
            };
            if !reached {
                continue;
            }
            self.offset_y = ((index as f32 - restore.rows_below_top as f32) * LINE_HEIGHT + restore.fraction).max(0.0);
            self.offset_x = restore.offset_x;
            self.restore_selection(&doc, restore.selection);
            return;
        }
        // The line is gone: stay where we were, clamped. The selection goes with it.
        self.offset_x = restore.offset_x;
        self.offset_y = (restore.rows_below_top as f32).max(0.0);
    }

    // ----- selection -----

    /// Both ends of the selection by line numbers (a row without one, such as filler, cannot be found again).
    fn capture_selection(&self, doc: &Document) -> Option<SelectionAnchor> {
        let selection = self.selection?;
        let rows = doc.pane_rows(self.layout, selection.pane);
        let end = |row: usize, column: usize| {
            let id = *rows.get(row)?;
            if id == FILLER {
                return None;
            }
            let row = doc.row(id);
            (row.old_line() != 0 || row.new_line() != 0).then(|| (row.old_line(), row.new_line(), column))
        };
        Some(SelectionAnchor {
            pane: selection.pane,
            anchor: end(selection.anchor_row, selection.anchor_col)?,
            caret: end(selection.caret_row, selection.caret_col)?,
        })
    }

    /// Puts a captured selection back on the rows with the same line numbers of a re-read document.
    fn restore_selection(&mut self, doc: &Document, saved: Option<SelectionAnchor>) {
        self.selection = None;
        let Some(saved) = saved else { return };
        let rows = doc.pane_rows(self.layout, saved.pane);
        let find = |(old, new, _): (u32, u32, usize)| {
            rows.iter().position(|&id| {
                id != FILLER && {
                    let row = doc.row(id);
                    row.old_line() == old && row.new_line() == new
                }
            })
        };
        if let (Some(anchor_row), Some(caret_row)) = (find(saved.anchor), find(saved.caret)) {
            self.selection = Some(Selection {
                pane: saved.pane,
                anchor_row,
                anchor_col: saved.anchor.2,
                caret_row,
                caret_col: saved.caret.2,
            });
        }
    }

    /// Whether any text is selected.
    pub fn has_selection(&self) -> bool {
        self.selection.is_some_and(|selection| !selection.is_empty())
    }

    /// The selected text (one side), as a copy puts it on the clipboard; empty without a selection.
    pub fn selected_text(&self) -> String {
        let (Some(doc), Some(selection)) = (&self.doc, &self.selection) else { return String::new() };
        selection::selected_text(doc, doc.pane_rows(self.layout, selection.pane), selection)
    }

    /// Copies the selection to the clipboard (nothing without one: the clipboard keeps what it had).
    pub fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let text = self.selected_text();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// The pointer menu acts on the side it opened on, even without a prior left-click. Keyboard
    /// selection keeps the current side (or the first pane) as in C#.
    pub fn select_all(&mut self, side: Option<usize>, cx: &mut Context<Self>) {
        let Some(doc) = self.doc.clone() else { return };
        let pane = match self.layout {
            Layout::Unified => 0,
            _ => side.or_else(|| self.selection.map(|s| s.pane)).unwrap_or(0),
        };
        let rows = doc.pane_rows(self.layout, pane);
        let Some(&last) = rows.last() else { return };
        self.selection = Some(Selection {
            pane,
            anchor_row: 0,
            anchor_col: 0,
            caret_row: rows.len() - 1,
            caret_col: selection::columns_of(&doc, last),
        });
        cx.notify();
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if self.selection.take().is_some() {
            cx.notify();
        }
    }

    /// Shift+arrows: moves the caret end of the selection (starting at the top visible line) and keeps it in view.
    fn extend_selection(&mut self, key: Extend, cx: &mut Context<Self>) {
        let Some(doc) = self.doc.clone() else { return };
        let top = (self.offset_y / LINE_HEIGHT) as usize;
        let current = self.selection.unwrap_or(Selection::caret_at(0, top, 0));
        let rows = doc.pane_rows(self.layout, current.pane);
        let page = ((self.pane_height(self.content().1) - LINE_HEIGHT).max(LINE_HEIGHT) / LINE_HEIGHT) as usize;
        let next = selection::extend(&doc, rows, current, key, page);
        self.selection = Some(next);
        let row_top = next.caret_row as f32 * LINE_HEIGHT;
        let height = self.pane_height(self.content().1);
        if row_top < self.offset_y {
            self.scroll_to(row_top, None, cx);
        } else if row_top + LINE_HEIGHT > self.offset_y + height {
            self.scroll_to(row_top + LINE_HEIGHT - height, None, cx);
        }
        cx.notify();
    }

    /// The pane, row and character position under a point of the view (clicks in the gutter hit column 0).
    fn hit_text(&self, x: f32, y: f32) -> Option<(usize, usize, usize)> {
        let doc = self.doc.as_ref()?;
        let gutter = self.gutter_width(doc);
        for (index, pane) in self.pane_rects().iter().enumerate() {
            if x < pane.x || x > pane.x + pane.w || y < pane.y || y > pane.y + pane.h {
                continue;
            }
            let rows = doc.pane_rows(self.layout, index);
            if rows.is_empty() {
                return None;
            }
            let row = (((y - pane.y + self.offset_y) / LINE_HEIGHT).floor().max(0.0) as usize).min(rows.len() - 1);
            let into_code = x - (pane.x + gutter + CODE_PADDING) + self.offset_x;
            let column = if into_code <= 0.0 {
                0
            } else {
                ((into_code / self.cw).round() as usize).min(selection::columns_of(doc, rows[row]))
            };
            return Some((index, row, column));
        }
        None
    }

    // ----- geometry -----

    fn row_count(&self) -> usize {
        self.doc.as_ref().map_or(0, |doc| doc.row_count(self.layout))
    }

    fn number_width(&self, doc: &Document) -> f32 {
        let digits = doc.max_line_number.to_string().len().max(3);
        (digits as f32 * self.cw + 16.0).ceil()
    }

    fn gutter_width(&self, doc: &Document) -> f32 {
        if self.whole_file {
            return self.number_width(doc);
        }
        let numbers = if self.layout == Layout::Unified { 2.0 } else { 1.0 };
        let pick = if self.staging_on() { PICK_WIDTH } else { 0.0 };
        let status = if self.has_staged_column() { MARKER_WIDTH } else { 0.0 };
        pick + numbers * self.number_width(doc) + status + MARKER_WIDTH
    }

    fn has_staged_column(&self) -> bool {
        !matches!(self.marks.staged, StagedLines::None)
            && self.doc.as_ref().is_some_and(|doc| Arc::as_ptr(doc) as usize == self.marks.doc)
    }

    fn extent_width(&self, doc: &Document) -> f32 {
        doc.max_columns as f32 * self.cw + 2.0 * CODE_PADDING
    }

    fn panes_width(&self, width: f32) -> f32 {
        let lane = if self.staging_on() { HUNK_LANE } else { 0.0 };
        (width - VBAR_WIDTH - lane).max(0.0)
    }

    fn needs_hbar(&self, width: f32) -> bool {
        let Some(doc) = &self.doc else { return false };
        let width = self.panes_width(width);
        let pane_w = if self.layout == Layout::Split { (width / 2.0).floor() } else { width };
        self.extent_width(doc) > pane_w - self.gutter_width(doc) - CODE_PADDING
    }

    /// The area of the panes: the element minus the scrollbars.
    fn content(&self) -> (f32, f32) {
        let (w, h) = self.size;
        let hbar = if self.needs_hbar(w) { HBAR_HEIGHT } else { 0.0 };
        (self.panes_width(w), (h - hbar).max(0.0))
    }

    fn pane_height(&self, content_h: f32) -> f32 {
        if self.layout == Layout::Stacked { (content_h / 2.0).floor() } else { content_h }
    }

    fn pane_rects(&self) -> Vec<PaneRect> {
        let (w, h) = self.content();
        match self.layout {
            Layout::Unified => vec![PaneRect { x: 0.0, y: 0.0, w, h }],
            Layout::Stacked => {
                let half = (h / 2.0).floor();
                vec![PaneRect { x: 0.0, y: 0.0, w, h: half }, PaneRect { x: 0.0, y: half + 1.0, w, h: h - half - 1.0 }]
            }
            Layout::Split => {
                let half = (w / 2.0).floor();
                vec![PaneRect { x: 0.0, y: 0.0, w: half, h }, PaneRect { x: half + 1.0, y: 0.0, w: w - half - 1.0, h }]
            }
        }
    }

    /// The size of the area the text is in (the element minus the scrollbars), when there are rows to select.
    fn text_area(&self, width: f32, height: f32) -> Option<(f32, f32)> {
        if !self.has_rows() {
            return None;
        }
        let hbar = if self.needs_hbar(width) { HBAR_HEIGHT } else { 0.0 };
        Some((self.panes_width(width), (height - hbar).max(0.0)))
    }

    fn code_viewport_width(&self) -> f32 {
        let Some(doc) = &self.doc else { return 0.0 };
        let (w, _) = self.content();
        let pane_w = if self.layout == Layout::Split { (w / 2.0).floor() } else { w };
        (pane_w - self.gutter_width(doc) - CODE_PADDING).max(0.0)
    }

    fn max_y(&self) -> f32 {
        (self.row_count() as f32 * LINE_HEIGHT - self.pane_height(self.content().1)).max(0.0)
    }

    fn max_x(&self) -> f32 {
        let Some(doc) = &self.doc else { return 0.0 };
        (self.extent_width(doc) - self.code_viewport_width()).max(0.0)
    }

    fn clamp(&mut self) {
        self.offset_y = self.offset_y.clamp(0.0, self.max_y());
        self.offset_x = self.offset_x.clamp(0.0, self.max_x());
    }

    /// For the bench (read-only): offsets, their ranges, the row extent, the painted bounds and the vertical
    /// track's centre x in window coordinates.
    pub fn probe(&self) -> ViewProbe {
        ViewProbe {
            offset: (self.offset_x, self.offset_y),
            max: (self.max_x(), self.max_y()),
            extent_y: self.row_count() as f32 * LINE_HEIGHT,
            bounds: self.window_bounds,
            track_center_x: VBAR_WIDTH / 2.0,
            can_next: self.can_go_next(),
        }
    }

    pub fn scroll_to(&mut self, y: f32, x: Option<f32>, cx: &mut Context<Self>) {
        let (old_y, old_x) = (self.offset_y, self.offset_x);
        self.offset_y = y.round();
        if let Some(x) = x {
            self.offset_x = x.round();
        }
        self.clamp();
        if old_y != self.offset_y || old_x != self.offset_x {
            self.restore = None;
            cx.emit(DiffEvent::Viewport);
            cx.notify();
        }
    }

    /// Only the active hit is painted. It is independent of the copy selection and picked Git lines.
    pub(super) fn show_match(&mut self, found: Option<Match>, cx: &mut Context<Self>) {
        self.found = found;
        if let Some(hit) = found {
            self.reveal_row(hit.row, cx);
            let start = hit.start as f32 * self.cw;
            let end = hit.end as f32 * self.cw;
            let width = self.code_viewport_width() - CODE_PADDING;
            let x = if start < self.offset_x {
                start
            } else if end > self.offset_x + width {
                (end - width).min(start)
            } else {
                self.offset_x
            };
            self.scroll_to(self.offset_y, Some(x), cx);
        }
        cx.notify();
    }

    // ----- change navigation -----

    /// The change block the reader is at (1-based; 0 above the first) and the block count.
    pub fn change_position(&self) -> (usize, usize) {
        let Some(doc) = &self.doc else { return (0, 0) };
        let blocks = doc.blocks(self.layout);
        if blocks.is_empty() {
            return (0, 0);
        }
        if let Some((block, offset)) = self.jump
            && (offset - self.offset_y).abs() < 0.5
            && block <= blocks.len()
        {
            return (block, blocks.len());
        }
        // A change jumped to sits two rows below the top; a hunk's first change is three rows below its start.
        let mut anchor = (self.offset_y / LINE_HEIGHT) as i64 + 3;
        let at_bottom = self.max_y() > 0.0 && self.offset_y >= self.max_y() - 0.5;
        if at_bottom {
            anchor = ((self.offset_y + self.pane_height(self.content().1)) / LINE_HEIGHT) as i64 - 1;
        }
        let count = blocks.partition_point(|&block| i64::from(block) <= anchor);
        (count, blocks.len())
    }

    pub fn can_go_next(&self) -> bool {
        let (current, total) = self.change_position();
        current < total
    }

    pub fn can_go_previous(&self) -> bool {
        self.change_position().0 > 1
    }

    pub fn next_change(&mut self, cx: &mut Context<Self>) {
        let (current, total) = self.change_position();
        if current < total {
            self.go_to_block(current + 1, cx);
        }
    }

    pub fn previous_change(&mut self, cx: &mut Context<Self>) {
        let (current, _) = self.change_position();
        if current > 1 {
            self.go_to_block(current - 1, cx);
        }
    }

    fn go_to_block(&mut self, block: usize, cx: &mut Context<Self>) {
        let Some(doc) = self.doc.clone() else { return };
        let blocks = doc.blocks(self.layout);
        self.scroll_to((blocks[block - 1] as f32 - 2.0) * LINE_HEIGHT, None, cx);
        self.jump = Some((block, self.offset_y));
        cx.emit(DiffEvent::Viewport);
        cx.notify();
    }

    // ----- input -----

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let page = (self.pane_height(self.content().1) - LINE_HEIGHT).max(LINE_HEIGHT);
        let modifiers = event.keystroke.modifiers;
        if event.keystroke.key == "escape" && matches!(self.drag, Drag::Number { .. }) {
            self.drag = Drag::None;
            self.target_line(None, cx);
            cx.stop_propagation();
            return;
        }
        let ctrl = modifiers.control || modifiers.platform;
        // Primary+C and Primary+A, exactly: Primary+Shift+C is the cherry-pick command's.
        let primary_only = if cfg!(target_os = "macos") { modifiers.platform } else { modifiers.control }
            && !modifiers.alt
            && !modifiers.shift
            && !(modifiers.control && modifiers.platform);
        let key = event.keystroke.key.as_str();
        if primary_only && (key == "c" || key == "a") {
            if key == "c" {
                self.copy_selection(cx);
            } else {
                self.select_all(None, cx);
            }
            cx.stop_propagation();
            return;
        }
        if modifiers.shift && !ctrl && !modifiers.alt && self.doc.is_some() {
            let extend = match key {
                "up" => Some(Extend::Up),
                "down" => Some(Extend::Down),
                "left" => Some(Extend::Left),
                "right" => Some(Extend::Right),
                "pageup" => Some(Extend::PageUp),
                "pagedown" => Some(Extend::PageDown),
                "home" => Some(Extend::Home),
                "end" => Some(Extend::End),
                _ => None,
            };
            if let Some(extend) = extend {
                self.extend_selection(extend, cx);
                cx.stop_propagation();
                return;
            }
        }
        if key == "escape" && !modifiers.modified() && self.selection.is_some() {
            self.clear_selection(cx);
            cx.stop_propagation();
            return;
        }
        if !modifiers.modified() && self.staging_on() && self.line_key(key, window, cx) {
            cx.stop_propagation();
            return;
        }
        // These move the pointed out line: the view around this one has what it takes.
        if self.line_keys && !modifiers.shift && !ctrl && matches!(key, "up" | "down" | "pageup" | "pagedown") {
            return;
        }
        let (y, x) = (self.offset_y, self.offset_x);
        match key {
            "down" => self.scroll_to(y + LINE_HEIGHT, None, cx),
            "up" => self.scroll_to(y - LINE_HEIGHT, None, cx),
            "pagedown" => self.scroll_to(y + page, None, cx),
            "pageup" => self.scroll_to(y - page, None, cx),
            "home" => self.scroll_to(if ctrl { 0.0 } else { y }, Some(0.0), cx),
            "end" => {
                let max_x = self.max_x();
                self.scroll_to(if ctrl { self.max_y() } else { y }, Some(if ctrl { x } else { max_x }), cx)
            }
            "right" => self.scroll_to(y, Some(x + 4.0 * self.cw), cx),
            "left" => self.scroll_to(y, Some(x - 4.0 * self.cw), cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    // ----- line staging -----

    /// Space, Enter, Esc and the arrow keys for the lines; true when the key was used.
    fn line_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match key {
            "space" => {
                let top = (self.offset_y / LINE_HEIGHT).floor() as usize;
                let Some(line) = self
                    .line_cursor
                    .filter(|&line| self.source_line(line).is_some())
                    .or_else(|| self.next_pickable(top, true))
                    .or_else(|| self.next_pickable(0, true))
                else {
                    return true;
                };
                self.line_cursor = Some(line);
                self.line_cursor_keyed = true;
                self.line_anchor = Some(line);
                if let Some(lines) = self.staging.clone() {
                    lines.update(cx, |lines, cx| lines.toggle_line(self.layout, line.pane, line.row, cx));
                }
                self.point_at(Some(line.row), cx);
                self.reveal_row(line.row, cx);
                cx.notify();
                true
            }
            "enter" if self.marks.count > 0 => {
                let id = match self.marks.action {
                    Some(LineAction::Unstage) => changes_commands::UNSTAGE_LINES,
                    _ => changes_commands::STAGE_LINES,
                };
                command::execute(id, window, cx);
                true
            }
            "escape" if self.marks.count > 0 || self.line_cursor.is_some() => {
                self.line_cursor = None;
                self.line_anchor = None;
                if let Some(lines) = self.staging.clone() {
                    lines.update(cx, |lines, cx| lines.clear(cx));
                }
                cx.notify();
                true
            }
            "up" | "down" | "left" | "right" => {
                let Some(from) = self.line_cursor else { return false };
                let next = match key {
                    "down" => self.next_pickable(from.row + 1, true),
                    "up" => self.next_pickable(from.row, false),
                    _ => {
                        let line = GutterLine { pane: usize::from(key == "right"), row: from.row };
                        if from.pane == line.pane || self.source_line(line).is_none() {
                            return false; // No other side in this direction: normal horizontal scrolling.
                        }
                        Some(line)
                    }
                };
                if let Some(line) = next {
                    self.line_cursor = Some(line);
                    self.line_cursor_keyed = true;
                    self.point_at(Some(line.row), cx);
                    self.reveal_row(line.row, cx);
                    if let Some(lines) = &self.staging {
                        lines.update(cx, |lines, cx| lines.announce_cursor(self.layout, line.pane, line.row, cx));
                    }
                    cx.notify();
                }
                true
            }
            _ => false,
        }
    }

    /// Keep to the same side when possible. A one-sided change has just one keyboard target.
    fn next_pickable(&self, from: usize, forward: bool) -> Option<GutterLine> {
        let count = self.row_count();
        let preferred = self.line_cursor.map_or(0, |line| line.pane);
        let at = |row| {
            [preferred, 1 - preferred]
                .into_iter()
                .map(|pane| GutterLine { pane, row })
                .find(|&line| self.source_line(line).is_some())
        };
        if forward { (from..count).find_map(at) } else { (0..from.min(count)).rev().find_map(at) }
    }

    /// Scrolls so row `row` is in view.
    fn reveal_row(&mut self, row: usize, cx: &mut Context<Self>) {
        let top = row as f32 * LINE_HEIGHT;
        let height = self.pane_height(self.content().1);
        if top < self.offset_y {
            self.scroll_to(top, None, cx);
        } else if top + LINE_HEIGHT > self.offset_y + height {
            self.scroll_to(top + LINE_HEIGHT - height, None, cx);
        }
    }

    /// Only a row in the document provides a hunk for "Stage hunk".
    fn point_at(&mut self, row: Option<usize>, cx: &mut Context<Self>) {
        let Some(lines) = self.staging.clone() else { return };
        let layout = self.layout;
        let hunk = row.and_then(|row| lines.read(cx).hunk_of(layout, row));
        if hunk != self.marks.target_hunk {
            lines.update(cx, |lines, cx| lines.set_target_hunk(hunk, cx));
        }
    }

    /// Keep the pane but do not clamp a point in blank space to the final change.
    fn row_at(&self, x: f32, y: f32) -> Option<(PaneRect, GutterLine)> {
        let (pane, rect) = self
            .pane_rects()
            .into_iter()
            .enumerate()
            .find(|(_, rect)| x >= rect.x && x < rect.x + rect.w && y >= rect.y && y < rect.y + rect.h)?;
        let row = ((y - rect.y + self.offset_y) / LINE_HEIGHT).floor() as usize;
        Some((rect, GutterLine { pane, row }))
    }

    /// The changed line under this pane's own selection box, number or marker.
    fn gutter_line(&self, x: f32, y: f32) -> Option<(PaneRect, GutterLine)> {
        if !self.staging_on() {
            return None;
        }
        let (rect, line) = self.row_at(x, y)?;
        self.changed_gutter_line(x, rect, line).map(|line| (rect, line))
    }

    fn in_status_slot(&self, x: f32, rect: PaneRect, doc: &Document) -> bool {
        let end = rect.x + self.gutter_width(doc) - MARKER_WIDTH;
        self.has_staged_column() && (end - MARKER_WIDTH..end).contains(&x)
    }

    fn changed_gutter_line(&self, x: f32, rect: PaneRect, line: GutterLine) -> Option<GutterLine> {
        let doc = self.doc.as_ref()?;
        if x >= rect.x + self.gutter_width(doc) || self.in_status_slot(x, rect, doc) {
            return None;
        }
        let source = doc.row(self.source_line(line)?);
        if self.layout == Layout::Unified {
            // A Unified addition has no old number, a removal no new number.
            let numbers = x - rect.x - PICK_WIDTH;
            let width = self.number_width(doc);
            if (0.0..2.0 * width).contains(&numbers) && (numbers >= width) != source.is_added() {
                return None;
            }
        }
        Some(line)
    }

    /// Only the populated number column is a direct action. In Unified, the other column is blank.
    fn number_left(&self, rect: PaneRect, line: GutterLine) -> Option<f32> {
        let doc = self.doc.as_ref()?;
        let source = doc.row(self.source_line(line)?);
        let second = self.layout == Layout::Unified && source.is_added();
        Some(rect.x + PICK_WIDTH + if second { self.number_width(doc) } else { 0.0 })
    }

    fn on_number(&self, x: f32, rect: PaneRect, line: GutterLine) -> bool {
        let Some(doc) = self.doc.as_ref() else { return false };
        self.number_left(rect, line).is_some_and(|left| x >= left && x < left + self.number_width(doc))
    }

    /// Keep the source id fixed while the user moves through the menu. LineStaging clears
    /// the target when the document changes and the command checks that it is still current.
    fn target_line(&self, line: Option<GutterLine>, cx: &mut Context<Self>) {
        let Some(lines) = &self.staging else { return };
        let id = line
            .and_then(|line| self.source_line(line))
            .filter(|_| self.staging_on() && self.doc.as_ref().is_some_and(|doc| lines.read(cx).is_for(doc)));
        lines.update(cx, |lines, cx| lines.set_target_line(id, cx));
    }

    pub(super) fn target_keyboard_line(&self, cx: &mut Context<Self>) {
        self.target_line(self.line_cursor, cx);
    }

    fn single_command(&self) -> &'static str {
        match self.marks.action {
            Some(LineAction::Unstage) => changes_commands::UNSTAGE_LINE,
            _ => changes_commands::STAGE_LINE,
        }
    }

    fn press_line(&mut self, line: GutterLine, shift: bool, cx: &mut Context<Self>) {
        let Some(lines) = self.staging.clone() else { return };
        let layout = self.layout;
        self.selection = None;
        if let Some(anchor) = self.line_anchor.filter(|_| shift) {
            let rows = anchor.row.min(line.row)..anchor.row.max(line.row) + 1;
            lines.update(cx, |lines, cx| lines.set_rows(layout, anchor.pane, rows, true, cx));
            self.line_cursor = Some(GutterLine { pane: anchor.pane, row: line.row });
        } else {
            let Some(id) = self.source_line(line) else { return };
            let state = !self.marks.is_picked(id);
            lines.update(cx, |lines, cx| {
                lines.begin_drag();
                lines.drag_to(layout, line.pane, line.row..line.row + 1, state, cx);
            });
            self.drag = Drag::Lines { start: line, state };
            self.line_anchor = Some(line);
            self.line_cursor = Some(line);
        }
        self.line_cursor_keyed = false;
        self.point_at(Some(line.row), cx);
        cx.notify();
    }

    /// Clamp a drag to the starting pane, including across the divider in Stacked.
    fn drag_lines(&mut self, y: f32, start: GutterLine, state: bool, cx: &mut Context<Self>) {
        let count = self.row_count();
        let Some(&pane) = self.pane_rects().get(start.pane).filter(|_| count > 0) else { return };
        if y < pane.y {
            self.scroll_to(self.offset_y - LINE_HEIGHT, None, cx);
        } else if y >= pane.y + pane.h {
            self.scroll_to(self.offset_y + LINE_HEIGHT, None, cx);
        }
        let y = y.clamp(pane.y, (pane.y + pane.h - 1.0).max(pane.y));
        let row = (((y - pane.y + self.offset_y) / LINE_HEIGHT).floor() as usize).min(count - 1);
        let line = GutterLine { pane: start.pane, row };
        if self.line_cursor == Some(line) {
            return;
        }
        self.line_cursor = Some(line);
        let layout = self.layout;
        let rows = start.row.min(row)..start.row.max(row) + 1;
        if let Some(lines) = self.staging.clone() {
            lines.update(cx, |lines, cx| lines.drag_to(layout, start.pane, rows, state, cx));
        }
        cx.notify();
    }

    /// Only while a screen reader is connected: expose the visible checkboxes and numbers without creating
    /// controls for the rest of the document. Their pointer handling stays with the drawn diff.
    fn accessible_lines(&self, cx: &Context<Self>) -> Vec<gpui::AnyElement> {
        let mut nodes = Vec::new();
        let Some(doc) = &self.doc else { return nodes };
        let first = (self.offset_y / LINE_HEIGHT).floor() as usize;
        let (doc_id, layout) = (self.doc_id, self.layout);
        let width = self.number_width(doc);
        let command_id = self.single_command();
        let blocked = command::registry(cx).and_then(|registry| registry.read(cx).blocked_reason(command_id, cx));
        let action = command::command(command_id, cx);
        for (pane, rect) in self.pane_rects().into_iter().enumerate() {
            let end = ((self.offset_y + rect.h) / LINE_HEIGHT).ceil() as usize;
            for row in first..end.min(self.row_count()) {
                let visible = doc.pane_rows(layout, pane)[row];
                if visible != FILLER && self.has_staged_column() {
                    let source = doc.row(visible);
                    if self.marks.staged.contains(visible, source.is_change()) {
                        let label = if source.is_added() {
                            format!("Staged addition, line {}", source.new_line())
                        } else if source.is_change() {
                            format!("Staged removal, line {}", source.old_line())
                        } else {
                            format!("Staged line {}", source.old_line())
                        };
                        let top = row as f32 * LINE_HEIGHT - self.offset_y;
                        nodes.push(
                            div()
                                .id(("diff-staged", row * 2 + pane))
                                .a11y(A11y::text(label))
                                .absolute()
                                .left(px(rect.x + self.gutter_width(doc) - 2. * MARKER_WIDTH))
                                .top(px(rect.y + top.max(0.)))
                                .w(px(MARKER_WIDTH))
                                .h(px((top + LINE_HEIGHT).min(rect.h) - top.max(0.)))
                                .into_any_element(),
                        );
                    }
                }
                if !self.staging_on() {
                    continue;
                }
                let Some(id) = line_id(doc, layout, pane, row) else { continue };
                let source = doc.row(id);
                let (kind, number) =
                    if source.is_added() { ("Added", source.new_line()) } else { ("Removed", source.old_line()) };
                let name = format!("{kind} line {number}");
                let line = GutterLine { pane, row };
                let Some(left) = self.number_left(rect, line) else { continue };
                let picker = A11y::check_box(name, self.marks.is_picked(id)).help("Space toggles this line");
                let single = A11y::button(format!("{} {number}, {}", action.label, kind.to_lowercase()))
                    .help(blocked.clone().map(SharedString::from).unwrap_or_else(|| action.description.clone()))
                    .disabled(blocked.is_some());
                let top = row as f32 * LINE_HEIGHT - self.offset_y;
                for (key, spec, x, w, direct) in
                    [("diff-pick", picker, rect.x, PICK_WIDTH, false), ("diff-apply", single, left, width, true)]
                {
                    let view = cx.weak_entity();
                    nodes.push(
                        div()
                            .id((key, id as usize))
                            .a11y(spec)
                            .absolute()
                            .left(px(x))
                            .top(px(rect.y + top.max(0.0)))
                            .w(px(w))
                            .h(px((top + LINE_HEIGHT).min(rect.h) - top.max(0.0)))
                            .on_a11y_action(gpui::accesskit::Action::Click, move |_, window, cx| {
                                view.update(cx, |view, cx| {
                                    if view.doc_id != doc_id || view.layout != layout || !view.staging_on() {
                                        return;
                                    }
                                    window.focus(&view.focus, cx);
                                    if direct {
                                        view.target_line(Some(line), cx);
                                        command::execute(command_id, window, cx);
                                    } else {
                                        view.line_cursor = Some(line);
                                        view.line_key("space", window, cx);
                                    }
                                })
                                .ok();
                            })
                            .into_any_element(),
                    );
                }
            }
        }
        nodes
    }

    fn end_line_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(lines) = self.staging.clone() {
            lines.update(cx, |lines, _| lines.end_drag());
        }
    }

    /// The pointer moved without a button: the gutter's hover tint and the hunk under it.
    fn hover_lines(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        if !self.staging_on() {
            return;
        }
        let (width, height) = self.content();
        let inside = x >= 0.0 && y >= 0.0 && x < width + HUNK_LANE && y < height;
        // Continue tracking the hunk through the gap between the last code column and the action.
        let hit = inside.then(|| self.row_at(x.min(width - 1.0), y)).flatten();
        let row = hit.map(|(_, line)| line.row).filter(|&row| row < self.row_count());
        let line = hit.and_then(|(rect, line)| self.changed_gutter_line(x, rect, line));
        let number = hit.is_some_and(|(rect, hit)| line.is_some() && self.on_number(x, rect, hit));
        let staged = hit.is_some_and(|(rect, hit)| {
            let Some(doc) = &self.doc else { return false };
            if !self.in_status_slot(x, rect, doc) {
                return false;
            }
            doc.pane_rows(self.layout, hit.pane)
                .get(hit.row)
                .is_some_and(|&id| id != FILLER && self.marks.staged.contains(id, doc.row(id).is_change()))
        });
        if row == self.hover_row
            && line == self.hover_line
            && number == self.hover_number
            && staged == self.hover_staged
        {
            return;
        }
        // Redraw only for what shows: the gutter's hover tint, and the hunk action (its hunk, or none).
        let hunk_of = |view: &Self, row: Option<usize>| -> Option<Option<usize>> {
            let lines = view.staging.as_ref()?.read(cx);
            row.map(|row| lines.hunk_of(view.layout, row))
        };
        let visible_change = staged != self.hover_staged
            || line != self.hover_line
            || number != self.hover_number
            || hunk_of(self, row) != hunk_of(self, self.hover_row);
        self.hover_staged = staged;
        self.hover_number = number;
        self.hover_row = row;
        self.hover_line = line;
        if let Some(row) = row {
            self.point_at(Some(row), cx);
        }
        if visible_change {
            cx.notify();
        }
    }

    /// The "Stage hunk" button beside the hunk under the pointer (or the keyboard's line), kept in view
    /// while the hunk is.
    fn hunk_action(&self, window: &Window, cx: &App) -> Option<gpui::AnyElement> {
        if !self.staging_on() {
            return None;
        }
        let lines = self.staging.as_ref()?.read(cx);
        let hunk = self.marks.target_hunk?;
        let in_hunk = |row: usize| lines.hunk_of(self.layout, row) == Some(hunk);
        let near = self.hover_row.is_some_and(in_hunk)
            || (self.line_cursor.is_some_and(|line| in_hunk(line.row)) && self.focus.is_focused(window));
        if !near {
            return None;
        }
        let rows = lines.hunk_rows(self.layout, hunk)?;
        let top = rows.start as f32 * LINE_HEIGHT - self.offset_y;
        let bottom = rows.end as f32 * LINE_HEIGHT - self.offset_y;
        let height = self.pane_height(self.content().1);
        if bottom <= 0.0 || top >= height || height < LINE_HEIGHT {
            return None;
        }
        let y = top.clamp(0.0, height - LINE_HEIGHT);
        let (id, icon) = match self.marks.action {
            Some(LineAction::Unstage) => (changes_commands::UNSTAGE_HUNK, ic::MINUS),
            _ => (changes_commands::STAGE_HUNK, ic::PLUS),
        };
        let registry = command::registry(cx)?;
        let spec = registry.read(cx).get(id).map(|command| A11y::command(command, None))?;
        let view = command::command(id, cx);
        let palette = *Palette::get(cx);
        let bounds = self.hunk_button.clone();
        Some(
            div()
                .id("diff-hunk-action")
                .a11y(spec)
                .occlude()
                .absolute()
                .top(px(y))
                .right(px(VBAR_WIDTH + (HUNK_LANE - LINE_HEIGHT) / 2.0))
                .size(px(LINE_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .border_1()
                .border_color(palette.popup_line)
                .bg(palette.raised_bg)
                .when(view.enabled, |d| d.cursor_pointer().hover(|s| s.bg(palette.row_hover)))
                .child(crate::kit::icon(icon, 12.0, if view.enabled { palette.accent } else { palette.text_disabled }))
                .child(
                    canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {}).absolute().top_0().left_0().size_full(),
                )
                .child(crate::kit::probe("diff:hunk-action"))
                .bind_command(id, cx)
                .into_any_element(),
        )
    }

    fn wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(LINE_HEIGHT));
        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
        self.scroll_to(self.offset_y - dy, Some(self.offset_x - dx), cx);
        cx.stop_propagation();
    }

    fn vertical_track(&self) -> PaneRect {
        let (w, _) = self.size;
        PaneRect { x: w - VBAR_WIDTH, y: 0.0, w: VBAR_WIDTH, h: self.content().1 }
    }

    fn horizontal_track(&self) -> PaneRect {
        let (w, h) = self.size;
        PaneRect { x: 0.0, y: h - HBAR_HEIGHT, w: self.panes_width(w), h: HBAR_HEIGHT }
    }

    fn vertical_thumb(&self, track: &PaneRect) -> (f32, f32) {
        let pane_h = self.pane_height(self.content().1);
        let extent = (self.row_count() as f32 * LINE_HEIGHT).max(1.0);
        if extent <= pane_h {
            return (0.0, 0.0);
        }
        let height = (track.h * pane_h / extent).max(24.0);
        let top = (track.h - height) * (self.offset_y / self.max_y().max(1.0)).clamp(0.0, 1.0);
        (track.y + top, height)
    }

    fn horizontal_thumb(&self, track: &PaneRect) -> (f32, f32) {
        let Some(doc) = &self.doc else { return (0.0, 0.0) };
        let viewport = self.code_viewport_width();
        let extent = self.extent_width(doc).max(1.0);
        if extent <= viewport {
            return (0.0, 0.0);
        }
        let width = (track.w * viewport / extent).max(24.0);
        let left = (track.w - width) * (self.offset_x / self.max_x().max(1.0));
        (track.x + left, width)
    }

    fn mouse_down(
        &mut self,
        position: (f32, f32),
        modifiers: gpui::Modifiers,
        clicks: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        if self.doc.is_none() {
            return;
        }
        let (px_, py) = position;
        let shift = modifiers.shift;
        let v = self.vertical_track();
        if px_ >= v.x && px_ <= v.x + v.w && py >= v.y && py <= v.y + v.h {
            let (thumb_top, thumb_h) = self.vertical_thumb(&v);
            if thumb_h <= 0.0 {
                return;
            }
            if py < thumb_top || py > thumb_top + thumb_h {
                // Jump: center the thumb on the pointer.
                let fraction = (py - v.y - thumb_h / 2.0) / (v.h - thumb_h).max(1.0);
                self.scroll_to(fraction.clamp(0.0, 1.0) * self.max_y(), None, cx);
            }
            self.drag = Drag::Vertical { origin: py, start: self.offset_y };
            cx.notify();
            return;
        }
        if self.needs_hbar(self.size.0) {
            let h = self.horizontal_track();
            if px_ >= h.x && px_ <= h.x + h.w && py >= h.y && py <= h.y + h.h {
                let (left, width) = self.horizontal_thumb(&h);
                if width <= 0.0 {
                    return;
                }
                if px_ < left || px_ > left + width {
                    let fraction = (px_ - h.x - width / 2.0) / (h.w - width).max(1.0);
                    self.scroll_to(self.offset_y, Some(fraction.clamp(0.0, 1.0) * self.max_x()), cx);
                }
                self.drag = Drag::Horizontal { origin: px_, start: self.offset_x };
                cx.notify();
                return;
            }
        }
        if let Some((rect, line)) = self.gutter_line(px_, py) {
            if !shift && self.on_number(px_, rect, line) {
                if clicks == 1 && !modifiers.modified() {
                    self.target_line(Some(line), cx);
                    if command::command(self.single_command(), cx).enabled {
                        self.drag = Drag::Number { start: line, origin: position };
                    }
                }
            } else {
                self.press_line(line, shift, cx);
            }
            return;
        }
        // A press in the text leaves the keyboard's line (the picked lines stay).
        self.line_cursor = None;
        self.line_anchor = None;
        let Some((pane, row, column)) = self.hit_text(px_, py) else { return };
        self.mark_clicked(row, cx);
        let extend = shift && self.selection.is_some_and(|selection| selection.pane == pane);
        self.selection = Some(match self.selection {
            Some(existing) if extend => Selection { caret_row: row, caret_col: column, ..existing },
            // A double or triple click takes the whole line.
            _ if clicks >= 2 => {
                let columns = self
                    .doc
                    .as_ref()
                    .map_or(0, |doc| selection::columns_of(doc, doc.pane_rows(self.layout, pane)[row]));
                Selection { pane, anchor_row: row, anchor_col: 0, caret_row: row, caret_col: columns }
            }
            _ => Selection::caret_at(pane, row, column),
        });
        self.drag = Drag::Select;
        cx.notify();
    }

    fn mark_clicked(&mut self, row: usize, cx: &mut Context<Self>) {
        if self.line_keys && self.marked != Some(row) {
            self.marked = Some(row);
            cx.emit(DiffEvent::Marked);
            cx.notify();
        }
    }

    /// A right-click: focus, and the pane opens its menu.
    fn right_click(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        // A right-click keeps the selection for Copy. Select all and Stage hunk use the point
        // where this menu opened, even if the pointer then moves across the split.
        let hit = self.window_bounds.and_then(|bounds| {
            let local = position - bounds.origin;
            self.row_at(f32::from(local.x), f32::from(local.y)).map(|(_, line)| line)
        });
        self.drag = Drag::None;
        self.target_line(hit, cx);
        self.point_at(hit.map(|line| line.row), cx);
        if let Some(line) = hit {
            self.mark_clicked(line.row, cx);
        }
        if let Some(handler) = &self.on_context_menu {
            window.prevent_default();
            handler(position, hit.map(|line| line.pane), self.has_selection(), window, cx);
        }
    }

    fn mouse_move(&mut self, position: (f32, f32), left_down: bool, cx: &mut Context<Self>) {
        let (x, y) = position;
        match self.drag {
            Drag::Vertical { origin, start } if left_down => {
                let track = self.vertical_track();
                let (_, height) = self.vertical_thumb(&track);
                let per_pixel = self.max_y() / (track.h - height).max(1.0);
                self.scroll_to(start + (y - origin) * per_pixel, None, cx);
                return;
            }
            Drag::Horizontal { origin, start } if left_down => {
                let track = self.horizontal_track();
                let (_, width) = self.horizontal_thumb(&track);
                let per_pixel = self.max_x() / (track.w - width).max(1.0);
                self.scroll_to(self.offset_y, Some(start + (x - origin) * per_pixel), cx);
                return;
            }
            Drag::Select if left_down => {
                self.drag_select(x, y, cx);
                return;
            }
            Drag::Number { start, origin } if left_down => {
                if !Self::near_press(position, origin) && self.staging_on() {
                    self.target_line(None, cx);
                    self.press_line(start, false, cx);
                    if let Drag::Lines { state, .. } = self.drag {
                        self.drag_lines(y, start, state, cx);
                    }
                }
                return;
            }
            Drag::Lines { start, state } if left_down => {
                self.drag_lines(y, start, state, cx);
                return;
            }
            Drag::None => {}
            drag => {
                if matches!(drag, Drag::Lines { .. }) {
                    self.end_line_drag(cx);
                }
                self.drag = Drag::None;
                cx.notify();
            }
        }
        self.hover_lines(x, y, cx);
        let v = self.vertical_track();
        let hover_v = x >= v.x && x <= v.x + v.w && y >= v.y && y <= v.y + v.h;
        let hover_h = self.needs_hbar(self.size.0) && {
            let h = self.horizontal_track();
            x >= h.x && x <= h.x + h.w && y >= h.y && y <= h.y + h.h
        };
        if hover_v != self.hover_v || hover_h != self.hover_h {
            self.hover_v = hover_v;
            self.hover_h = hover_h;
            cx.notify();
        }
    }

    /// The pointer moved with the button down over a text selection: the caret follows it, clamped into the pane the
    /// selection is in; past the top or bottom edge the view scrolls a line.
    fn drag_select(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        let (Some(selection), true) = (self.selection, self.doc.is_some()) else { return };
        let content_h = self.content().1;
        if y < 0.0 {
            self.scroll_to(self.offset_y - LINE_HEIGHT, None, cx);
        } else if y > content_h {
            self.scroll_to(self.offset_y + LINE_HEIGHT, None, cx);
        }
        let panes = self.pane_rects();
        let Some(pane) = panes.get(selection.pane.min(panes.len() - 1)) else { return };
        let x = x.clamp(pane.x, (pane.x + pane.w - 1.0).max(pane.x));
        let y = y.clamp(pane.y, (pane.y + pane.h - 1.0).max(pane.y));
        if let Some((hit_pane, row, column)) = self.hit_text(x, y)
            && hit_pane == selection.pane
            && (row != selection.caret_row || column != selection.caret_col)
        {
            self.selection = Some(Selection { caret_row: row, caret_col: column, ..selection });
            cx.notify();
        }
    }

    fn near_press((x, y): (f32, f32), origin: (f32, f32)) -> bool {
        (x - origin.0).abs() < 4.0 && (y - origin.1).abs() < 4.0
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Drag::Number { start, origin } = self.drag
            && event.button == MouseButton::Left
            && !event.modifiers.modified()
            && !crate::dialogs::modal_open(cx)
            && !crate::kit::popup_open(cx)
            && let Some(bounds) = self.window_bounds
        {
            let local = event.position - bounds.origin;
            let position = (f32::from(local.x), f32::from(local.y));
            if Self::near_press(position, origin)
                && let Some((rect, line)) = self.gutter_line(position.0, position.1)
                && line == start
                && self.on_number(position.0, rect, line)
                && self.staging.as_ref().is_some_and(|lines| lines.read(cx).target_line() == self.source_line(line))
            {
                command::execute(self.single_command(), window, cx);
            }
        }
        if matches!(self.drag, Drag::Number { .. }) {
            self.target_line(None, cx);
        }
        if matches!(self.drag, Drag::Lines { .. }) {
            self.end_line_drag(cx);
        }
        if self.drag != Drag::None {
            self.drag = Drag::None;
            cx.notify();
        }
    }

    // ----- painting -----

    fn ensure_metrics(&mut self, cx: &App) {
        if self.code_font.is_some() {
            return;
        }
        let mut font = font("JetBrains Mono");
        font.features = gpui::FontFeatures::disable_ligatures();
        let system = cx.text_system();
        let id = system.resolve_font(&font);
        if let Ok(advance) = system.advance(id, px(CODE_SIZE), '0') {
            self.cw = f32::from(advance.width);
        }
        self.code_font = Some(font);
    }

    fn shape(
        &self,
        window: &Window,
        text: &str,
        size: f32,
        font: &Font,
        color: Hsla,
        force: Option<f32>,
    ) -> ShapedLine {
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window.text_system().shape_line(SharedString::from(text.to_string()), px(size), &[run], force.map(px))
    }

    pub(super) fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let started = std::time::Instant::now();
        self.paint_core(bounds, window, cx);
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        if ms > 8.0 {
            if sgd_trace::enabled() {
                sgd_trace::write(
                    "slow-paint",
                    serde_json::json!({ "ms": (ms * 10.0).round() / 10.0, "offset_y": self.offset_y, "cached_lines": self.lines.len() }),
                );
            }
            if std::env::var_os("SGD_DIFF_PAINT_LOG").is_some() {
                use std::io::Write;
                if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open("diff_paint.log") {
                    let _ = writeln!(
                        file,
                        "paint {ms:.1} ms at offset {} (cached lines {})",
                        self.offset_y,
                        self.lines.len()
                    );
                }
            }
        }
    }

    fn paint_core(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_metrics(cx);
        let palette = *Palette::get(cx);
        if self.cached_dark != Some(palette.is_dark) {
            self.cached_dark = Some(palette.is_dark);
            self.lines.clear();
            self.numbers.clear();
            self.bands.clear();
            self.tags.clear();
        }
        self.size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        self.window_bounds = Some(bounds);
        let before = self.offset_y;
        if let Some(row) = self.start.take() {
            self.offset_y = row as f32 * LINE_HEIGHT;
        }
        if let Some(row) = self.reveal.take() {
            // A third from the top, so that what is around the line is seen.
            let height = self.pane_height(self.content().1);
            let top = row as f32 * LINE_HEIGHT;
            if top < self.offset_y || top + LINE_HEIGHT > self.offset_y + height {
                self.offset_y = (top - height / 3.0).max(0.0).round();
            }
            let first = self.highlights_of(Some(row)).next();
            if let Some((from, to)) = first {
                let (start, end) = (from as f32 * self.cw, to as f32 * self.cw);
                let width = self.code_viewport_width() - CODE_PADDING;
                if start < self.offset_x {
                    self.offset_x = start;
                } else if end > self.offset_x + width {
                    self.offset_x = (end - width).min(start).round();
                }
            }
        }
        self.clamp();
        // (what is drawn beside a whole file follows its scroll position: it is told when painting moves it)
        if self.whole_file && self.offset_y != before {
            let entity = cx.entity();
            cx.defer(move |cx| entity.update(cx, |_, cx| cx.emit(DiffEvent::Viewport)));
        }
        let origin = bounds.origin;
        window.paint_quad(fill(bounds, palette.surface_bg));
        self.register_listeners(bounds, window, cx);

        let Some(doc) = self.doc.clone() else { return };
        if doc.row_count(self.layout) == 0 {
            return;
        }
        let tokens = self.tokens.clone();
        let panes = self.pane_rects();
        let unified = self.layout == Layout::Unified;
        let number_w = self.number_width(&doc);
        let gutter = self.gutter_width(&doc);
        let lines = (self.staging_on(), self.focus.is_focused(window));
        let rel =
            |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(origin.x + px(x), origin.y + px(y)), size(px(w), px(h)));

        if self.staging_on() {
            let (w, h) = self.content();
            window.paint_quad(fill(rel(w, 0.0, HUNK_LANE, h), palette.diff_gutter_bg));
        }
        for (index, pane) in panes.iter().enumerate() {
            let mask = ContentMask { bounds: rel(pane.x, pane.y, pane.w, pane.h) };
            let rows = doc.pane_rows(self.layout, index);
            window.with_content_mask(Some(mask), |window| {
                self.paint_pane(
                    window,
                    cx,
                    &palette,
                    &doc,
                    tokens.as_deref(),
                    rows,
                    *pane,
                    origin,
                    number_w,
                    gutter,
                    unified,
                    index == 0,
                    lines,
                );
            });
        }

        // Pane separator.
        if panes.len() == 2 {
            let second = panes[1];
            let (content_w, content_h) = self.content();
            let line = if self.layout == Layout::Split {
                rel(second.x - 1.0, 0.0, 1.0, content_h)
            } else {
                rel(0.0, second.y - 1.0, content_w, 1.0)
            };
            window.paint_quad(fill(line, palette.line));
        }

        self.paint_vertical_bar(window, &palette, &doc, origin);
        if self.needs_hbar(self.size.0) {
            self.paint_horizontal_bar(window, &palette, origin);
        }

        // Deferred: it runs after this frame was drawn and presented.
        let was_first = !self.signalled_first;
        let rows = doc.row_count(self.layout);
        if was_first {
            self.signalled_first = true;
            self.painted_offset = (self.offset_x, self.offset_y);
            let entity = cx.entity();
            cx.defer(move |cx| entity.update(cx, |_, cx| cx.emit(DiffEvent::FirstRows { rows })));
        }
        // `Complete` as the C# DiffView's `CompleteRendered`: the first frame that draws rows of a complete document;
        // it does not wait for syntax colours (they refine the rows later, as in the C# app).
        if !self.signalled_complete {
            self.signalled_complete = true;
            let entity = cx.entity();
            cx.defer(move |cx| entity.update(cx, |_, cx| cx.emit(DiffEvent::Complete)));
        }
        let now = (self.offset_x, self.offset_y);
        if !was_first && now != self.painted_offset {
            self.painted_offset = now;
            let entity = cx.entity();
            cx.defer(move |cx| entity.update(cx, |_, cx| cx.emit(DiffEvent::ViewportChanged)));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_pane(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        palette: &Palette,
        doc: &Document,
        tokens: Option<&sgd_workspace::syntax::Tokens>,
        rows: &[u32],
        pane: PaneRect,
        origin: Point<Pixels>,
        number_w: f32,
        gutter: f32,
        unified: bool,
        is_before: bool,
        (staging, focused): (bool, bool),
    ) {
        let rel =
            |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(origin.x + px(x), origin.y + px(y)), size(px(w), px(h)));
        let count = rows.len();
        if count == 0 || pane.w <= 0.0 || pane.h <= 0.0 {
            return;
        }
        let first = (self.offset_y / LINE_HEIGHT).floor() as usize;
        let visible = (pane.h / LINE_HEIGHT).ceil() as usize + 1;
        let last = (first + visible).min(count - 1);
        let numbers_left = pane.x + if staging { PICK_WIDTH } else { 0.0 };
        let code_left = pane.x + gutter;
        let status_left = code_left - 2. * MARKER_WIDTH;
        let code_w = (pane.w - gutter).max(0.0);

        window.paint_quad(fill(rel(pane.x, pane.y, gutter, pane.h), palette.diff_gutter_bg));
        // The selection of this pane, ordered; none (the usual case) costs this one test per row below.
        let selection = self
            .selection
            .filter(|selection| selection.pane == usize::from(!is_before) && !selection.is_empty())
            .map(Selection::normalized);

        let mut filler_start: Option<usize> = None;
        let mut index = first;
        while index <= last + 1 {
            let id = if index <= last { rows[index] } else { FILLER - 1 };
            let is_filler = index <= last && id == FILLER;
            if is_filler {
                filler_start.get_or_insert(index);
                index += 1;
                continue;
            }
            if let Some(start) = filler_start.take() {
                self.paint_filler(window, palette, pane, origin, start, index - 1);
            }
            if index > last {
                break;
            }
            let top = pane.y + index as f32 * LINE_HEIGHT - self.offset_y;
            let row = doc.row(id);
            if row.is_note() {
                // Collapsed context: a band across gutter and code with a centered count.
                window.paint_quad(fill(rel(pane.x, top, pane.w, LINE_HEIGHT), palette.diff_hunk_bg));
                self.paint_band(window, cx, palette, &row, pane, origin, top);
                index += 1;
                continue;
            }

            let (background, gutter_tint, mark, inline) = match row.kind() {
                RowKind::Added => (
                    Some(palette.diff_added_bg),
                    palette.diff_added_gutter,
                    palette.diff_added_mark,
                    Some(palette.diff_added_inline),
                ),
                RowKind::Removed => (
                    Some(palette.diff_removed_bg),
                    palette.diff_removed_gutter,
                    palette.diff_removed_mark,
                    Some(palette.diff_removed_inline),
                ),
                _ => (None, palette.diff_gutter_bg, palette.diff_line_number, None),
            };
            let line = GutterLine { pane: usize::from(!is_before), row: index };
            if let Some(background) = background {
                // Line staging: a picked line's gutter and a bar at its start; the hover tint on the gutter under the
                // pointer.
                let picked = staging && self.marks.is_picked(id);
                let gutter_fill = if picked {
                    palette.diff_line_picked_gutter
                } else if staging && self.hover_line == Some(line) {
                    palette.diff_line_hover_gutter
                } else {
                    gutter_tint
                };
                window.paint_quad(fill(rel(code_left, top, code_w, LINE_HEIGHT), background));
                window.paint_quad(fill(rel(pane.x, top, gutter, LINE_HEIGHT), gutter_fill));
                if staging {
                    let check = rel(pane.x + 4.0, top + 4.0, 12.0, 12.0);
                    let (fill_color, border) =
                        if picked { (palette.accent, palette.accent) } else { (gutter_fill, palette.diff_line_number) };
                    window.paint_quad(quad(check, px(2.0), fill_color, 1.0, border, BorderStyle::default()));
                    if picked {
                        let _ = window.paint_svg(
                            check,
                            ic::CHECK.into(),
                            None,
                            Default::default(),
                            palette.accent_text,
                            cx,
                        );
                        window.paint_quad(fill(rel(code_left, top, 3.0, LINE_HEIGHT), palette.accent));
                    }
                }
            }
            if staging && focused && self.line_cursor_keyed && self.line_cursor == Some(line) {
                window.paint_quad(quad(
                    rel(pane.x + 1.0, top + 1.0, gutter - 2.0, LINE_HEIGHT - 2.0),
                    px(2.0),
                    Hsla::transparent_black(),
                    1.5,
                    palette.focus_ring,
                    BorderStyle::default(),
                ));
            }

            // The unboxed tick is index status, independent of the checkbox for the next operation.
            if self.has_staged_column() && self.marks.staged.contains(id, row.is_change()) {
                let check = rel(status_left + 1., top + 3., 14., 14.);
                let _ = window.paint_svg(check, ic::CHECK.into(), None, Default::default(), palette.accent, cx);
            }

            if self.marked == Some(index) {
                window.paint_quad(fill(rel(pane.x, top, pane.w, LINE_HEIGHT), palette.row_selected));
                window.paint_quad(fill(rel(pane.x, top, 3.0, LINE_HEIGHT), palette.accent));
            }
            // Line numbers and marker.
            if self.whole_file {
                self.paint_number(window, cx, palette, row.new_line(), numbers_left + number_w - 8.0, top, origin);
            } else if unified {
                self.paint_number(window, cx, palette, row.old_line(), numbers_left + number_w - 8.0, top, origin);
                self.paint_number(
                    window,
                    cx,
                    palette,
                    row.new_line(),
                    numbers_left + 2.0 * number_w - 8.0,
                    top,
                    origin,
                );
            } else {
                let number = if is_before { row.old_line() } else { row.new_line() };
                self.paint_number(window, cx, palette, number, numbers_left + number_w - 8.0, top, origin);
            }
            if background.is_some() {
                let sign = if row.is_added() { "+" } else { "−" };
                let font = self.code_font.clone().unwrap();
                let line = self.shape(window, sign, CODE_SIZE, &font, mark, Some(self.cw));
                let x = pane.x + gutter - MARKER_WIDTH + (MARKER_WIDTH - self.cw) / 2.0;
                let _ = line.paint(
                    point(origin.x + px(x), origin.y + px(top)),
                    px(LINE_HEIGHT),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }

            // Code, clipped to the code area.
            let code_mask = ContentMask { bounds: rel(code_left, pane.y, code_w, pane.h) };
            let x = code_left + CODE_PADDING - self.offset_x;
            window.with_content_mask(Some(code_mask), |window| {
                // (under the selection and the text, in a colour of its own)
                for (from, to) in self.highlights_of(Some(index)) {
                    window.paint_quad(quad(
                        rel(x + from as f32 * self.cw, top + 1., (to - from) as f32 * self.cw, LINE_HEIGHT - 2.),
                        px(2.),
                        palette.warning_soft,
                        1.0,
                        palette.warning_line,
                        BorderStyle::default(),
                    ));
                }
                if let Some(range) = selection
                    && index >= range.anchor_row
                    && index <= range.caret_row
                {
                    self.paint_selection(window, palette, &row, range, index, x, top, origin);
                }
                self.paint_code(
                    window,
                    cx,
                    palette,
                    doc,
                    tokens,
                    &row,
                    x,
                    top,
                    code_left,
                    code_left + code_w,
                    inline,
                    origin,
                );
                if let Some(hit) = self.found
                    && hit.pane == usize::from(!is_before)
                    && hit.row == index
                {
                    let left = x + hit.start as f32 * self.cw;
                    let width = (hit.end - hit.start) as f32 * self.cw;
                    window.paint_quad(quad(
                        rel(left - 1., top + 1., width + 2., LINE_HEIGHT - 2.),
                        px(2.),
                        Hsla::transparent_black(),
                        1.5,
                        palette.focus_ring,
                        BorderStyle::default(),
                    ));
                }
            });
            index += 1;
        }
        if let Some(start) = filler_start.take() {
            self.paint_filler(window, palette, pane, origin, start, last);
        }

        // The change reached with Previous/Next: an accent bar along its rows at the gutter edge.
        if let Some((block, offset)) = self.jump {
            let blocks = doc.blocks(self.layout);
            if (offset - self.offset_y).abs() < 0.5 && block <= blocks.len() {
                let start = blocks[block - 1] as usize;
                let mut end = start;
                while end + 1 < count && (rows[end + 1] == FILLER || doc.row(rows[end + 1]).is_change()) {
                    end += 1;
                }
                let bar_top = pane.y + start as f32 * LINE_HEIGHT - self.offset_y;
                window.paint_quad(fill(
                    rel(pane.x, bar_top, 3.0, (end - start + 1) as f32 * LINE_HEIGHT),
                    palette.accent,
                ));
            }
        }
    }

    /// The selected part of one row: a block behind its text. A selected line break shows as a little extra width.
    #[allow(clippy::too_many_arguments)]
    fn paint_selection(
        &self,
        window: &mut Window,
        palette: &Palette,
        row: &Row<'_>,
        range: Selection,
        index: usize,
        x: f32,
        top: f32,
        origin: Point<Pixels>,
    ) {
        let columns = row.character_count();
        let from = if index == range.anchor_row { range.anchor_col.min(columns) } else { 0 };
        let to = if index == range.caret_row { range.caret_col.min(columns) } else { columns };
        let left = x + from as f32 * self.cw;
        let mut right = x + to as f32 * self.cw;
        if index != range.caret_row {
            right += self.cw / 2.0;
        }
        if right <= left {
            return;
        }
        let rect = Bounds::new(point(origin.x + px(left), origin.y + px(top)), size(px(right - left), px(LINE_HEIGHT)));
        window.paint_quad(fill(rect, palette.selection_bg));
    }

    /// A run of filler rows: hatched, the hatch anchored to content coordinates so it scrolls with the rows.
    fn paint_filler(
        &mut self,
        window: &mut Window,
        palette: &Palette,
        pane: PaneRect,
        origin: Point<Pixels>,
        first: usize,
        last: usize,
    ) {
        let top = pane.y + first as f32 * LINE_HEIGHT - self.offset_y;
        let height = (last - first + 1) as f32 * LINE_HEIGHT;
        // Only the visible part, with its top on the 8 px lattice of the run, so the stripes do not move when it is cut.
        let visible_top = top.max(pane.y);
        let cut = ((visible_top - top) / 8.0).floor() * 8.0;
        let draw_top = top + cut;
        let draw_bottom = (top + height).min(pane.y + pane.h);
        if draw_bottom <= draw_top {
            return;
        }
        let rect = Bounds::new(
            point(origin.x + px(pane.x), origin.y + px(draw_top)),
            size(px(pane.w), px(draw_bottom - draw_top)),
        );
        window.paint_quad(fill(rect, palette.diff_filler_bg));
        window.paint_quad(fill(rect, pattern_slash(palette.diff_filler_hatch, 1.4, 6.6)));
    }

    fn paint_band(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        palette: &Palette,
        row: &Row<'_>,
        pane: PaneRect,
        origin: Point<Pixels>,
        top: f32,
    ) {
        let text = if row.hidden_lines() > 0 { format!("⋯  {}", row.text()) } else { "⋯".to_string() };
        if !self.bands.contains_key(&text) {
            if self.bands.len() > 256 {
                self.bands.clear();
            }
            let ui = window.text_style().font();
            let line = self.shape(window, &text, 11.5, &ui, palette.diff_hunk_text, None);
            self.bands.insert(text.clone(), line);
        }
        let line = &self.bands[&text];
        let width = f32::from(line.width);
        let x = (pane.x + (pane.w - width) / 2.0).round();
        let _ =
            line.paint(point(origin.x + px(x), origin.y + px(top)), px(LINE_HEIGHT), TextAlign::Left, None, window, cx);
    }

    fn paint_number(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        palette: &Palette,
        number: u32,
        right: f32,
        top: f32,
        origin: Point<Pixels>,
    ) {
        if number == 0 {
            return;
        }
        if !self.numbers.contains_key(&number) {
            if self.numbers.len() > MAX_CACHED_LINES {
                self.numbers.clear();
            }
            let font = self.code_font.clone().unwrap();
            let line =
                self.shape(window, &number.to_string(), CODE_SIZE, &font, palette.diff_line_number, Some(self.cw));
            self.numbers.insert(number, line);
        }
        let line = &self.numbers[&number];
        let x = right - f32::from(line.width);
        let _ =
            line.paint(point(origin.x + px(x), origin.y + px(top)), px(LINE_HEIGHT), TextAlign::Left, None, window, cx);
    }

    /// One row's code: inline highlights, then the shaped chunks that intersect `[clip_left, clip_right]`, then the
    /// invisible-change tag.
    #[allow(clippy::too_many_arguments)]
    fn paint_code(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        palette: &Palette,
        doc: &Document,
        tokens: Option<&sgd_workspace::syntax::Tokens>,
        row: &Row<'_>,
        x: f32,
        top: f32,
        clip_left: f32,
        clip_right: f32,
        inline: Option<Hsla>,
        origin: Point<Pixels>,
    ) {
        let text = row.text();
        let cw = self.cw;
        let char_index = |byte: usize| row.character_at(byte);
        let rel_rect =
            |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(origin.x + px(x), origin.y + px(y)), size(px(w), px(h)));
        if let Some(inline) = inline {
            for span in row.spans() {
                let from = char_index(span.start as usize);
                let to = char_index((span.start + span.len) as usize);
                let left = x + from as f32 * cw;
                let width = (to - from) as f32 * cw;
                if left + width >= clip_left && left <= clip_right {
                    window.paint_quad(fill(rel_rect(left, top + 2.0, width.max(2.0), LINE_HEIGHT - 4.0), inline));
                }
            }
        }
        let char_len = row.character_count();
        if !text.is_empty() {
            let first_char = (((clip_left - x) / cw).floor().max(0.0)) as usize;
            let last_char = (((clip_right - x) / cw).ceil().max(0.0) as usize).min(char_len.saturating_sub(1));
            if last_char >= first_char {
                let src = row.id();
                let spans = tokens.map(|t| t.spans(src)).unwrap_or(&[]);
                let colored = tokens.is_some();
                for chunk in first_char / CHUNK..=last_char / CHUNK {
                    let key = (src, chunk as u32, colored);
                    if !self.lines.contains_key(&key) {
                        if self.lines.len() > MAX_CACHED_LINES {
                            self.lines.clear();
                        }
                        if let Some(line) = self.build_chunk(window, palette, row, chunk, spans) {
                            self.lines.insert(key, line);
                        } else {
                            continue;
                        }
                    }
                    let left = x + (chunk * CHUNK) as f32 * cw;
                    let line = &self.lines[&key];
                    let _ = line.paint(
                        point(origin.x + px(left), origin.y + px(top)),
                        px(LINE_HEIGHT),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
            }
        }
        if let Some(note) = row.invisible_change() {
            // What the text does not show: the line ending or tabs versus spaces when the shown text is identical on
            // both sides, or "No newline at end of file" on a changed last line without a terminator.
            if !self.tags.contains_key(note) {
                let ui = window.text_style().font();
                let line = self.shape(window, note, 10.0, &ui, palette.diff_hunk_text, None);
                self.tags.insert(note.to_string(), line);
            }
            let line = &self.tags[note];
            let end = x + char_len as f32 * cw + 6.0;
            if let Some(inline) = inline {
                window.paint_quad(fill(
                    rel_rect(end - 3.0, top + 3.0, f32::from(line.width) + 6.0, LINE_HEIGHT - 6.0),
                    inline,
                ));
            }
            let _ = line.paint(
                point(origin.x + px(end), origin.y + px(top)),
                px(LINE_HEIGHT),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
        let _ = doc;
    }

    /// Shapes characters `[chunk * 256, chunk * 256 + 256)` of a row, coloured by `spans`.
    fn build_chunk(
        &self,
        window: &Window,
        palette: &Palette,
        row: &Row<'_>,
        chunk: usize,
        spans: &[TokenSpan],
    ) -> Option<ShapedLine> {
        let text = row.text();
        let start = row.byte_at(chunk * CHUNK);
        let end = row.byte_at((chunk + 1) * CHUNK);
        if start >= end {
            return None;
        }
        let font = self.code_font.clone()?;
        let color_of = |class: Class| match class {
            Class::Plain => palette.code_text,
            Class::Comment => palette.code_comment,
            Class::String => palette.code_string,
            Class::Keyword => palette.code_keyword,
            Class::Number => palette.code_number,
            Class::Type => palette.code_type,
            Class::Function => palette.code_function,
            Class::Tag => palette.code_tag,
        };
        let mut runs: Vec<TextRun> = Vec::new();
        let mut push = |len: usize, color: Hsla| {
            if len == 0 {
                return;
            }
            match runs.last_mut() {
                Some(last) if last.color == color => last.len += len,
                _ => runs.push(TextRun {
                    len,
                    font: font.clone(),
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }),
            }
        };
        let mut position = start;
        for span in spans {
            let span_start = span.start as usize;
            let span_end = span_start + span.len as usize;
            if span_end <= start {
                continue;
            }
            if span_start >= end {
                break;
            }
            let from = span_start.max(position).max(start);
            let to = span_end.min(end);
            if to <= from {
                continue;
            }
            push(from - position, palette.code_text);
            push(to - from, color_of(span.class));
            position = to;
        }
        push(end - position, palette.code_text);
        let shown = SharedString::from(text[start..end].to_string());
        Some(window.text_system().shape_line(shown, px(CODE_SIZE), &runs, Some(px(self.cw))))
    }

    fn paint_vertical_bar(
        &mut self,
        window: &mut Window,
        palette: &Palette,
        doc: &Arc<Document>,
        origin: Point<Pixels>,
    ) {
        // Transparent track: a thin neutral thumb, with the overview ruler's change marks in a 4 px lane beside it.
        let track = self.vertical_track();
        let lane = track.x + track.w - RULER_WIDTH;
        let marks = self.ruler(doc, track.h, palette);
        for (y, height, kind) in marks {
            let color = match kind {
                1 => palette.diff_added_mark.opacity(RULER_OPACITY),
                2 => palette.diff_removed_mark.opacity(RULER_OPACITY),
                _ => palette.line_strong,
            };
            let rect =
                Bounds::new(point(origin.x + px(lane), origin.y + px(track.y + y)), size(px(RULER_WIDTH), px(height)));
            window.paint_quad(fill(rect, color));
        }
        let (thumb_top, thumb_h) = self.vertical_thumb(&track);
        if thumb_h > 0.0 {
            let active = self.hover_v || matches!(self.drag, Drag::Vertical { .. });
            let width = if active { 8.0 } else { 6.0 };
            let left = if active { track.x } else { track.x + 1.0 };
            let rect = Bounds::new(point(origin.x + px(left), origin.y + px(thumb_top)), size(px(width), px(thumb_h)));
            let color = if active { palette.scroll_thumb_hover } else { palette.scroll_thumb };
            window.paint_quad(quad(
                rect,
                px(width / 2.0),
                color,
                0.0,
                Hsla::transparent_black(),
                BorderStyle::default(),
            ));
        }
    }

    fn paint_horizontal_bar(&mut self, window: &mut Window, palette: &Palette, origin: Point<Pixels>) {
        let track = self.horizontal_track();
        let (left, width) = self.horizontal_thumb(&track);
        if width <= 0.0 {
            return;
        }
        let active = self.hover_h || matches!(self.drag, Drag::Horizontal { .. });
        let height = if active { 8.0 } else { 6.0 };
        let rect = Bounds::new(
            point(origin.x + px(left), origin.y + px(track.y + (track.h - height) / 2.0 + 0.5)),
            size(px(width), px(height)),
        );
        let color = if active { palette.scroll_thumb_hover } else { palette.scroll_thumb };
        window.paint_quad(quad(rect, px(height / 2.0), color, 0.0, Hsla::transparent_black(), BorderStyle::default()));
    }

    /// The change marks beside the scrollbar: `(y, height, kind)` with kind 1 added, 2 removed, 3 both.
    fn ruler(&mut self, doc: &Arc<Document>, track_h: f32, _palette: &Palette) -> Vec<(f32, f32, u8)> {
        let rows = doc.row_count(self.layout);
        let key = (track_h as u32, rows, self.doc_id, self.layout);
        if let Some(ruler) = &self.ruler
            && ruler.key == key
        {
            return ruler.marks.clone();
        }
        let mut list = Vec::new();
        let pixels = track_h as usize;
        if rows > 0 && pixels > 0 {
            // A row never claims more of the lane than its own height, so in a file shorter than the view each mark
            // sits beside its rows instead of stretching down the lane.
            let per_row = (pixels as f32 / rows as f32).min(LINE_HEIGHT);
            let mut marks = vec![0u8; pixels];
            let before = doc.pane_rows(self.layout, 0);
            let after = doc.pane_rows(self.layout, 1);
            for index in 0..rows {
                let mut kind = row_kind(doc, before[index]);
                if self.layout != Layout::Unified && !matches!(kind, Some(RowKind::Added | RowKind::Removed)) {
                    kind = row_kind(doc, after[index]);
                }
                let bit = match kind {
                    Some(RowKind::Added) => 1u8,
                    Some(RowKind::Removed) => 2u8,
                    _ => continue,
                };
                let from = (index as f32 * per_row) as usize;
                let to = (from + 1).max(((index + 1) as f32 * per_row) as usize);
                for mark in marks.iter_mut().take(to.min(pixels)).skip(from) {
                    *mark |= bit;
                }
            }
            let mut pixel = 0;
            while pixel < pixels {
                let value = marks[pixel];
                if value == 0 {
                    pixel += 1;
                    continue;
                }
                let start = pixel;
                while pixel < pixels && marks[pixel] == value {
                    pixel += 1;
                }
                list.push((start as f32, ((pixel - start) as f32).max(2.0), value));
            }
        }
        self.ruler = Some(Ruler { key, marks: list.clone() });
        list
    }

    fn register_listeners(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let hunk_button = self.hunk_button.clone();
        // Whether the pointer at `position` is on the diff itself: on its surface with nothing occluding it there, or
        // on the hunk action, which is part of the diff although it occludes it.
        let Some(surface) = self.surface.clone() else { return };
        let button = hunk_button.clone();
        let reaches = move |position: Point<Pixels>, window: &Window| {
            surface.should_handle_scroll(window) || button.get().is_some_and(|button| button.contains(&position))
        };
        let reaches_move = reaches.clone();
        window.on_mouse_event({
            let view = view.clone();
            let reaches = reaches.clone();
            move |event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble
                    || !bounds.contains(&event.position)
                    || !reaches(event.position, window)
                    || crate::dialogs::modal_open(cx)
                    || crate::kit::popup_open(cx)
                {
                    return;
                }
                view.update(cx, |view, cx| view.wheel(event, cx));
            }
        });
        window.on_mouse_event({
            let view = view.clone();
            move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble
                    || !matches!(event.button, MouseButton::Left | MouseButton::Right)
                    || !bounds.contains(&event.position)
                    || !reaches(event.position, window)
                    || crate::dialogs::modal_open(cx)
                    || crate::kit::popup_open(cx)
                    || hunk_button.get().is_some_and(|button| button.contains(&event.position))
                {
                    return;
                }
                if event.button == MouseButton::Right {
                    view.update(cx, |view, cx| view.right_click(event.position, window, cx));
                    return;
                }
                let local = event.position - bounds.origin;
                view.update(cx, |view, cx| {
                    view.mouse_down(
                        (f32::from(local.x), f32::from(local.y)),
                        event.modifiers,
                        event.click_count,
                        window,
                        cx,
                    )
                });
            }
        });
        window.on_mouse_event({
            let view = view.clone();
            move |event: &MouseMoveEvent, phase, window, cx| {
                // These listeners run on the window even over an occluding menu. Do not retarget
                // Stage hunk while the pointer travels from the invocation point to the command.
                let covered = event.pressed_button.is_none()
                    && bounds.contains(&event.position)
                    && !reaches_move(event.position, window);
                if phase != DispatchPhase::Bubble
                    || covered
                    || crate::dialogs::modal_open(cx)
                    || crate::kit::popup_open(cx)
                {
                    return;
                }
                let local = event.position - bounds.origin;
                let left_down = event.pressed_button == Some(MouseButton::Left);
                view.update(cx, |view, cx| view.mouse_move((f32::from(local.x), f32::from(local.y)), left_down, cx));
            }
        });
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            view.update(cx, |view, cx| view.mouse_up(event, window, cx));
        });
    }
}

/// What the view tests need to find text on screen and to read the selection.
#[cfg(any(test, feature = "selfcheck"))]
impl DiffView {
    pub(super) fn selection(&self) -> Option<Selection> {
        self.selection
    }

    pub(super) fn document(&self) -> Option<Arc<Document>> {
        self.doc.clone()
    }

    /// The first row of `pane` whose text contains `needle`.
    pub(super) fn row_containing(&self, pane: usize, needle: &str) -> Option<usize> {
        let doc = self.doc.as_ref()?;
        doc.pane_rows(self.layout, pane)
            .iter()
            .position(|&id| id != FILLER && !doc.row(id).is_note() && doc.row(id).text().contains(needle))
    }

    /// Where the window shows the line-number gutter of row `row` in `pane` (the middle of the row), as the last frame
    /// drew it.
    pub(super) fn gutter_point(&self, pane: usize, row: usize) -> Point<Pixels> {
        let bounds = self.window_bounds.unwrap();
        let rect = self.pane_rects()[pane];
        let y = rect.y + row as f32 * LINE_HEIGHT - self.offset_y + LINE_HEIGHT / 2.0;
        assert!(y >= 0.0 && y < rect.y + rect.h, "row {row} is not on screen");
        point(bounds.origin.x + px(rect.x + 6.0), bounds.origin.y + px(y))
    }

    /// The populated number column, excluding the checkbox and +/- marker.
    pub(super) fn number_point(&self, pane: usize, row: usize) -> Point<Pixels> {
        let rect = self.pane_rects()[pane];
        let left = self.number_left(rect, GutterLine { pane, row }).expect("a changed line");
        let x = left + self.number_width(self.doc.as_ref().unwrap()) - 8.0 - self.cw / 2.0;
        point(self.window_bounds.unwrap().origin.x + px(x), self.gutter_point(pane, row).y)
    }

    /// The gutter currently highlighted under the pointer.
    pub(super) fn hovered_line(&self) -> Option<(usize, usize)> {
        self.hover_line.map(|line| (line.pane, line.row))
    }

    /// The right edge of the last pane and the left edge of the scrollbar, in window coordinates.
    pub(super) fn code_and_scrollbar_edges(&self) -> (Pixels, Pixels) {
        let x = self.window_bounds.unwrap().origin.x;
        let pane = *self.pane_rects().last().unwrap();
        (x + px(pane.x + pane.w), x + px(self.vertical_track().x))
    }

    /// The side and row Space picks.
    pub(super) fn line_cursor(&self) -> Option<(usize, usize)> {
        self.line_cursor.map(|line| (line.pane, line.row))
    }

    pub(super) fn layout(&self) -> Layout {
        self.layout
    }

    /// Where the window shows character `column` of row `row` in `pane` (the middle of the row), as the last frame
    /// drew it.
    pub(super) fn cell_point(&self, pane: usize, row: usize, column: usize) -> Point<Pixels> {
        let (doc, bounds) = (self.doc.as_ref().unwrap(), self.window_bounds.unwrap());
        let rect = self.pane_rects()[pane];
        let x = rect.x + self.gutter_width(doc) + CODE_PADDING - self.offset_x + column as f32 * self.cw;
        let y = rect.y + row as f32 * LINE_HEIGHT - self.offset_y + LINE_HEIGHT / 2.0;
        assert!(y >= 0.0 && y < rect.y + rect.h, "row {row} is not on screen");
        point(bounds.origin.x + px(x), bounds.origin.y + px(y))
    }
}

fn row_kind(doc: &Document, id: u32) -> Option<RowKind> {
    (id != FILLER).then(|| doc.row(id).kind())
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hunk_action = self.hunk_action(window, cx);
        if hunk_action.is_none() {
            self.hunk_button.set(None);
        }
        // Expose the range without building a copy of the selected text on every frame. Row
        // positions include folded context and alignment fillers, so these are display rows.
        let mut comparison = A11y::group(if self.whole_file { "File" } else { "Comparison" }).help(if self.staging_on() {
            "Space selects a line. Left and Right switch sides. Enter applies the selection. Shift+F10 offers the current line."
        } else {
            "Select text to copy."
        });
        if let Some(selected) = self.selection.filter(|s| !s.is_empty()).map(Selection::normalized) {
            let side = match (self.layout, selected.pane) {
                _ if self.whole_file => "File",
                (Layout::Unified, _) => "Unified",
                (_, 0) => "Before",
                _ => "After",
            };
            comparison = comparison.value(format!(
                "{side}, selected from row {} column {} to row {} column {}",
                selected.anchor_row + 1,
                selected.anchor_col + 1,
                selected.caret_row + 1,
                selected.caret_col + 1
            ));
        }
        let status = self.staging_on().then(|| {
            div()
                .id("diff-lines-status")
                .a11y(A11y::status(self.marks.announcement.clone(), LiveSetting::Polite))
                .absolute()
                .size_0()
        });
        div()
            .id("diff")
            .a11y(comparison)
            .when(self.hover_staged, |d| d.tooltip(crate::kit::tip("Already staged")))
            .when(self.staging_on() && self.hover_line.is_some(), |d| {
                if self.hover_number {
                    let id = self.single_command();
                    let reason = command::registry(cx).and_then(|registry| registry.read(cx).blocked_reason(id, cx));
                    let text = reason.map(SharedString::from).unwrap_or_else(|| command::command(id, cx).description);
                    return d.tooltip(crate::kit::tip(text));
                }
                let text = match self.hover_line.and_then(|line| self.source_line(line)) {
                    Some(id) if self.marks.is_picked(id) => "Deselect this line",
                    _ if self.marks.action == Some(LineAction::Unstage) => {
                        "Select this line to unstage it. Shift+click selects a range on the same side."
                    }
                    _ => "Select this line to stage it. Shift+click selects a range on the same side.",
                };
                d.tooltip(crate::kit::tip(text))
            })
            .relative()
            .size_full()
            .key_context("DiffView")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| this.key_down(event, window, cx)))
            .child(DiffElement { view: cx.entity() })
            .when(window.is_a11y_active() && (self.staging_on() || self.has_staged_column()), |d| {
                d.children(self.accessible_lines(cx))
            })
            .children(hunk_action)
            .children(status)
    }
}

/// The element that paints the diff into its bounds.
pub struct DiffElement {
    view: Entity<DiffView>,
}

impl Element for DiffElement {
    type RequestLayoutState = ();
    /// The text area, which shows the text cursor.
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Hitbox> {
        // The whole diff, for what its window-level listeners may take: a popup over it occludes it.
        let surface = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.view.update(cx, |view, _| view.surface = Some(surface));
        // C#: the I-beam over the text, not over the scrollbars.
        let area = self.view.read(cx).text_area(f32::from(bounds.size.width), f32::from(bounds.size.height))?;
        let area = Bounds::new(bounds.origin, size(px(area.0), px(area.1)));
        Some(window.insert_hitbox(area, HitboxBehavior::Normal))
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        hitbox: &mut Option<Hitbox>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(hitbox) = hitbox {
            window.set_cursor_style(CursorStyle::IBeam, hitbox);
            // Over the gutter of a line that can be picked for staging: the hand (the later style wins).
            if self.view.read(cx).hover_line.is_some() {
                window.set_cursor_style(CursorStyle::PointingHand, hitbox);
            }
        }
        self.view.update(cx, |view, cx| view.paint(bounds, window, cx));
    }
}
