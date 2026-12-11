//! Pieces the lists share: the status letter and its colour (C#: the `StatusKind` brushes in `Theme/`), the list's
//! centered state message (C#: the `ViewState` overlay) and the flex helper of the History split. The rows themselves
//! are `sgd_workspace::workflow::{FileItem, CommitItem}`; colours stay in the views.

use gpui::{App, Div, Entity, Hsla, SharedString, div, prelude::*, px};
use sgd_workspace::shell::ViewState;
use sgd_workspace::workflow::{FileItem, FileStatusKind};

use crate::assets::MONO_FONT;
use crate::palette::Palette;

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
        .child(text)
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
