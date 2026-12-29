//! Pieces the lists share: the status letter and its colour (C#: the `StatusKind` brushes in `Theme/`), the list's
//! centered state message (C#: the `ViewState` overlay) and the flex helper of the History split. The rows themselves
//! are `sgd_workspace::workflow::{FileItem, CommitItem}`; colours stay in the views.

use gpui::{
    AnyElement, App, Div, Entity, FocusHandle, Hsla, SharedString, UniformListScrollHandle, Window, div, prelude::*, px,
};
use sgd_workspace::shell::ViewState;
use sgd_workspace::workflow::{FileItem, FileStatusKind};

use crate::assets::MONO_FONT;
use crate::kit::probe;
use crate::palette::Palette;

/// How far a key moves the selection of a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Rows(isize),
    /// By as many rows as the list shows.
    Pages(isize),
    First,
    Last,
}

impl Step {
    /// The row this leads to from `current` in a list of `count` rows, never past its ends (nothing selected: the
    /// first row). None: the list is empty.
    pub fn from(self, current: Option<usize>, count: usize, list: &UniformListScrollHandle) -> Option<usize> {
        let last = count.checked_sub(1)?;
        let by = match self {
            Step::First => return Some(0),
            Step::Last => return Some(last),
            Step::Rows(rows) => rows,
            Step::Pages(pages) => pages.saturating_mul(rows_in_view(count, list)),
        };
        Some(current.map_or(0, |current| current.saturating_add_signed(by).min(last)))
    }
}

/// How many of a list's `count` rows (all of one height) are in view, at least one.
fn rows_in_view(count: usize, list: &UniformListScrollHandle) -> isize {
    let Some(size) = list.0.borrow().last_item_size else { return 1 };
    let row = size.contents.height / count.max(1) as f32;
    if row <= px(0.) { 1 } else { ((size.item.height / row) as isize).max(1) }
}

/// The status letter's colour.
pub fn status_color(kind: FileStatusKind, palette: &Palette) -> Hsla {
    match kind {
        FileStatusKind::Added | FileStatusKind::Untracked => palette.status_added,
        FileStatusKind::Modified => palette.status_modified,
        FileStatusKind::Deleted => palette.status_deleted,
        FileStatusKind::Renamed => palette.status_renamed,
        FileStatusKind::Conflict => palette.status_conflict,
    }
}

/// The coloured status letter at the end of a file row (14 px column, mono, bold).
pub fn status_letter(row: &FileItem, palette: &Palette) -> Div {
    div()
        .w(px(14.))
        .flex_none()
        .flex()
        .justify_center()
        .font_family(MONO_FONT)
        .text_size(px(11.5))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(status_color(row.status_kind, palette))
        .child(row.letter.clone())
}

/// The list's centered message, when it shows one.
pub fn state_message(state: &Entity<ViewState>, cx: &App) -> Option<SharedString> {
    let state = state.read(cx);
    state.is_visible().then(|| state.message().clone()).filter(|text| !text.is_empty())
}

/// The muted text over a list (no changes, reading, nothing matches).
pub fn state_overlay(text: SharedString, palette: &Palette) -> Div {
    div()
        .absolute()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.))
        .text_color(palette.text_muted)
        // (a flex item of its own, so that a long sentence wraps and is not cut at both sides)
        .child(div().min_w(px(0.)).px(px(12.)).text_center().child(text))
}

/// `element` grows by `factor` from a zero basis (C#: a `*` row of a `Grid`).
pub fn grow(mut element: Div, factor: f32) -> Div {
    element.style().flex_grow = Some(factor);
    element.style().flex_basis = Some(gpui::relative(0.).into());
    element
}

/// The 2 px accent bar at the left of a selected row.
pub fn selection_bar(palette: &Palette) -> Div {
    div().absolute().left(px(0.)).top(px(5.)).bottom(px(5.)).w(px(2.)).rounded(px(1.)).bg(palette.accent)
}

/// The keyboard is in `focus` and was last used to get there or to move: a focused row or control draws its frame.
pub fn keyboard_in(focus: &FocusHandle, window: &Window) -> bool {
    focus.is_focused(window) && window.last_input_was_keyboard()
}

/// What a list puts into its current row (the one the arrows move), a `relative` box that is also the selection's
/// background: with `framed` ([`keyboard_in`] of the list's focus) the 1.5 px keyboard frame on the same bounds.
pub fn current_row_marks(framed: bool, palette: &Palette) -> Vec<AnyElement> {
    let mut marks = vec![probe("list:selected-row").into_any_element()];
    if framed {
        // (placed by its corner: left to the layout, it would start after the row's left padding)
        let line = div().size_full().rounded(px(4.)).border(px(1.5)).border_color(palette.focus_ring);
        let frame = div().absolute().top_0().left_0().size_full().child(probe("list:focus-ring")).child(line);
        marks.push(frame.into_any_element());
    }
    marks
}

/// The ring of a focused control on the dark chrome (C#: `SgFocusRingChrome`): `outset` px outside its box.
pub fn chrome_ring(id: impl Into<SharedString>, outset: f32, palette: &Palette) -> Div {
    div()
        .absolute()
        .top(px(-outset))
        .left(px(-outset))
        .right(px(-outset))
        .bottom(px(-outset))
        .rounded(px(8.))
        .border(px(1.5))
        .border_color(palette.chrome_accent)
        .child(probe(id))
}
