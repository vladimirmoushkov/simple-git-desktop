//! The colours of the rows' status letters. The rows themselves are `sgd_workspace::workflow::{FileItem,
//! CommitItem}`; colours stay in the views.

use gpui::Hsla;
use sgd_workspace::workflow::FileStatusKind;

use crate::palette::Palette;

/// The status letter's colour (C#: the `StatusKind` brushes in `Theme/`).
pub fn status_color(kind: FileStatusKind, palette: &Palette) -> Hsla {
    match kind {
        FileStatusKind::Added | FileStatusKind::Untracked => palette.status_added,
        FileStatusKind::Modified => palette.status_modified,
        FileStatusKind::Deleted => palette.status_deleted,
        FileStatusKind::Renamed => palette.status_renamed,
        FileStatusKind::Conflict => palette.status_conflict,
    }
}
