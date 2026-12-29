//! Comparison rows (ported from `src/SimpleGit.Workspace/Comparison`): the patch becomes aligned Split rows with
//! filler, Unified rows, collapsed "N unchanged lines" separators, inline word changes and change blocks, stored
//! compactly (struct of arrays over one text buffer). No GPUI here.

mod align;
mod builder;
mod document;
mod inline;

pub use document::{
    CHARACTER_STEP, Document, FILLER, FileHeader, Layout, MAX_ESTIMATED_BYTES, MAX_SOURCE_ROWS, NO_NEWLINE_NOTE, Row,
    RowKind, Span, Status, TAB_SIZE, display_columns,
};

#[cfg(test)]
mod tests;
