//! Text selection of the drawn diff, without any drawing: the selection itself, the text it copies and the character
//! positions it is made of. Ports the selection part of `Desktop/Controls/DiffView.cs` (`Selection`, `SelectedText`,
//! `ExtendSelection`); `view.rs` owns the pointer, the keys and the painting.
//!
//! A selection lives in one pane (Split and Stacked have two, Unified one) and runs from an anchor to a caret, both a
//! (row, column) pair. Rows are indices into the pane's row list (filler rows and collapsed bands included, so the
//! indices are the ones the painter uses) and columns count characters of the shown text, as the painter does: the
//! text has its tabs expanded to spaces already (`sgd_model::TAB_SIZE`), so a copied tab is its spaces, as in C#.
//! Nothing here allocates until a copy asks for the text.

use sgd_model::{Document, FILLER};

/// A line break in copied text: C#'s `Environment.NewLine`.
pub const NEWLINE: &str = if cfg!(windows) { "\r\n" } else { "\n" };

/// A selection in one pane, from an anchor to a caret (row and character position).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub pane: usize,
    pub anchor_row: usize,
    pub anchor_col: usize,
    pub caret_row: usize,
    pub caret_col: usize,
}

impl Selection {
    /// A caret at one place (what a click makes).
    pub fn caret_at(pane: usize, row: usize, col: usize) -> Self {
        Selection { pane, anchor_row: row, anchor_col: col, caret_row: row, caret_col: col }
    }

    /// Ordered so the anchor is before the caret.
    pub fn normalized(self) -> Self {
        if self.anchor_row < self.caret_row || self.anchor_row == self.caret_row && self.anchor_col <= self.caret_col {
            self
        } else {
            Selection {
                pane: self.pane,
                anchor_row: self.caret_row,
                anchor_col: self.caret_col,
                caret_row: self.anchor_row,
                caret_col: self.anchor_col,
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor_row == self.caret_row && self.anchor_col == self.caret_col
    }
}

/// Characters of the text a row shows (nothing for filler rows and collapsed bands: they have no code text).
pub fn columns_of(doc: &Document, id: u32) -> usize {
    if id == FILLER {
        return 0;
    }
    let row = doc.row(id);
    if row.is_note() {
        return 0;
    }
    row.character_count()
}

/// The selected text (one side): partial first and last lines, filler and collapsed bands skipped, lines joined with
/// `NEWLINE`. Empty for an empty selection.
pub fn selected_text(doc: &Document, rows: &[u32], selection: &Selection) -> String {
    if selection.is_empty() || rows.is_empty() {
        return String::new();
    }
    let range = selection.normalized();
    let mut text = String::new();
    let mut first_line = true;
    for (index, &id) in rows.iter().enumerate().take(range.caret_row.saturating_add(1)).skip(range.anchor_row) {
        if id == FILLER {
            continue;
        }
        let row = doc.row(id);
        if row.is_note() {
            continue;
        }
        let shown = row.text();
        let from = if index == range.anchor_row { row.byte_at(range.anchor_col) } else { 0 };
        let to = if index == range.caret_row { row.byte_at(range.caret_col) } else { shown.len() };
        if !first_line {
            text.push_str(NEWLINE);
        }
        first_line = false;
        if to > from {
            text.push_str(&shown[from..to]);
        }
    }
    text
}

/// A key that moves the caret end of the selection (Shift+arrows).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extend {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
}

/// Where the caret goes for `key` from `selection` (`page_rows` rows for the page keys): the new selection, which
/// keeps its anchor. `rows` is the pane's row list.
pub fn extend(doc: &Document, rows: &[u32], selection: Selection, key: Extend, page_rows: usize) -> Selection {
    if rows.is_empty() {
        return selection;
    }
    let last = rows.len() - 1;
    let mut row = selection.caret_row.min(last);
    let mut column = selection.caret_col;
    match key {
        Extend::Up => row = row.saturating_sub(1),
        Extend::Down => row = (row + 1).min(last),
        Extend::PageUp => row = row.saturating_sub(page_rows),
        Extend::PageDown => row = (row + page_rows).min(last),
        Extend::Home => column = 0,
        Extend::End => column = columns_of(doc, rows[row]),
        Extend::Left => {
            if column > 0 {
                column -= 1;
            } else if row > 0 {
                row -= 1;
                column = columns_of(doc, rows[row]);
            }
        }
        Extend::Right => {
            if column < columns_of(doc, rows[row]) {
                column += 1;
            } else if row < last {
                row += 1;
                column = 0;
            }
        }
    }
    column = column.min(columns_of(doc, rows[row]));
    Selection { caret_row: row, caret_col: column, ..selection }
}

#[cfg(test)]
mod tests {
    use sgd_core::{PatchLine, PatchLineKind};
    use sgd_model::Layout;

    use super::*;

    fn line(text: String, kind: PatchLineKind, old: Option<u32>, new: Option<u32>) -> PatchLine {
        PatchLine { text: text.into(), kind, old_line: old, new_line: new }
    }

    fn context(text: &str, old: u32, new: u32) -> PatchLine {
        line(format!(" {text}"), PatchLineKind::Context, Some(old), Some(new))
    }

    fn removed(text: &str, old: u32) -> PatchLine {
        line(format!("-{text}"), PatchLineKind::Removed, Some(old), None)
    }

    fn added(text: &str, new: u32) -> PatchLine {
        line(format!("+{text}"), PatchLineKind::Added, None, Some(new))
    }

    /// Context, a changed line that pairs up, an added line (filler in the before pane) and context.
    fn document() -> Document {
        Document::build(
            &[
                line("@@ -1,3 +1,4 @@".into(), PatchLineKind::Hunk, None, None),
                context("alpha", 1, 1),
                removed("beta", 2),
                added("beta two", 2),
                added("gamma", 3),
                context("delta", 3, 4),
            ],
            sgd_model::MAX_SOURCE_ROWS,
        )
    }

    fn pane(doc: &Document, pane: usize) -> Vec<u32> {
        doc.pane_rows(Layout::Split, pane).to_vec()
    }

    fn nl(text: &str) -> String {
        text.replace('\n', NEWLINE)
    }

    fn text_rows(doc: &Document, rows: &[u32]) -> Vec<usize> {
        // The indices of the rows that carry code text (not the hunk band, not filler).
        rows.iter()
            .enumerate()
            .filter(|&(_, &id)| id != FILLER && !doc.row(id).is_note())
            .map(|(index, _)| index)
            .collect()
    }

    #[test]
    fn a_selection_across_rows_copies_the_partial_first_and_last_lines() {
        let doc = document();
        let after = pane(&doc, 1);
        let rows = text_rows(&doc, &after);
        let selection =
            Selection { pane: 1, anchor_row: rows[0], anchor_col: 2, caret_row: *rows.last().unwrap(), caret_col: 3 };
        assert_eq!(selected_text(&doc, &after, &selection), nl("pha\nbeta two\ngamma\ndel"));
        // Dragging backwards selects the same text.
        let backwards = Selection {
            anchor_row: selection.caret_row,
            anchor_col: selection.caret_col,
            caret_row: selection.anchor_row,
            caret_col: selection.anchor_col,
            ..selection
        };
        assert_eq!(selected_text(&doc, &after, &backwards), selected_text(&doc, &after, &selection));
    }

    #[test]
    fn filler_rows_and_bands_add_no_lines() {
        let doc = document();
        let before = pane(&doc, 0);
        assert!(before.contains(&FILLER), "the added line has filler opposite");
        let everything = Selection {
            pane: 0,
            anchor_row: 0,
            anchor_col: 0,
            caret_row: before.len() - 1,
            caret_col: columns_of(&doc, *before.last().unwrap()),
        };
        assert_eq!(selected_text(&doc, &before, &everything), nl("alpha\nbeta\ndelta"));
    }

    /// A file that became a link has two parts, and each pane has the lines of its own.
    #[test]
    fn a_selection_over_both_parts_copies_their_lines_only() {
        let header = |text: &str| line(text.into(), PatchLineKind::Header, None, None);
        let hunk = |text: &str| line(text.into(), PatchLineKind::Hunk, None, None);
        let doc = Document::build(
            &[
                header("diff --git a/l b/l"),
                header("deleted file mode 100644"),
                hunk("@@ -1,2 +0,0 @@"),
                removed("one", 1),
                removed("two", 2),
                header("diff --git a/l b/l"),
                header("new file mode 120000"),
                hunk("@@ -0,0 +1 @@"),
                added("goal", 1),
                line("\\ No newline at end of file".into(), PatchLineKind::Plain, None, None),
            ],
            sgd_model::MAX_SOURCE_ROWS,
        );
        for (layout, pane, expected) in
            [(Layout::Split, 0, "one\ntwo"), (Layout::Split, 1, "goal"), (Layout::Unified, 0, "one\ntwo\ngoal")]
        {
            let rows = doc.pane_rows(layout, pane);
            let last = rows.len() - 1;
            let all = Selection {
                pane,
                anchor_row: 0,
                anchor_col: 0,
                caret_row: last,
                caret_col: columns_of(&doc, rows[last]),
            };
            assert_eq!(selected_text(&doc, rows, &all), nl(expected), "{layout:?} {pane}");
        }
    }

    #[test]
    fn an_empty_selection_copies_nothing() {
        let doc = document();
        let after = pane(&doc, 1);
        let caret = Selection::caret_at(1, 2, 3);
        assert!(caret.is_empty());
        assert_eq!(selected_text(&doc, &after, &caret), "");
    }

    #[test]
    fn columns_count_characters_not_bytes_and_tabs_are_their_spaces() {
        let doc = Document::build(
            &[
                line("@@ -1,2 +1,2 @@".into(), PatchLineKind::Hunk, None, None),
                added("\u{4f60}\u{597d} caf\u{e9}", 1),
                added("\ta\tb", 2),
            ],
            sgd_model::MAX_SOURCE_ROWS,
        );
        let after = pane(&doc, 1);
        let rows = text_rows(&doc, &after);
        assert_eq!(columns_of(&doc, after[rows[0]]), 7);
        let first = Selection { pane: 1, anchor_row: rows[0], anchor_col: 1, caret_row: rows[0], caret_col: 6 };
        assert_eq!(selected_text(&doc, &after, &first), "\u{597d} caf");
        // A tab is expanded to the next stop of four columns before the text is a row.
        let tabbed = Selection { pane: 1, anchor_row: rows[1], anchor_col: 0, caret_row: rows[1], caret_col: 9 };
        assert_eq!(selected_text(&doc, &after, &tabbed), "    a   b");
    }

    #[test]
    fn a_long_line_is_copied_across_its_shaping_chunks() {
        let long: String = (0..700).map(|n| char::from(b'a' + (n % 26) as u8)).collect();
        let doc = Document::build(
            &[line("@@ -0,0 +1 @@".into(), PatchLineKind::Hunk, None, None), added(&long, 1)],
            sgd_model::MAX_SOURCE_ROWS,
        );
        let after = pane(&doc, 1);
        let row = text_rows(&doc, &after)[0];
        let selection = Selection { pane: 1, anchor_row: row, anchor_col: 250, caret_row: row, caret_col: 520 };
        assert_eq!(selected_text(&doc, &after, &selection), long[250..520]);
    }

    #[test]
    fn extending_moves_the_caret_and_keeps_the_anchor() {
        let doc = document();
        let after = pane(&doc, 1);
        let rows = text_rows(&doc, &after);
        let start = Selection::caret_at(1, rows[0], 0);
        let down = extend(&doc, &after, start, Extend::Down, 10);
        assert_eq!((down.anchor_row, down.caret_row), (rows[0], rows[0] + 1));
        // Right at the end of a line goes to the start of the next; Left at the start goes back.
        let end = extend(&doc, &after, start, Extend::End, 10);
        assert_eq!(end.caret_col, 5);
        let next = extend(&doc, &after, end, Extend::Right, 10);
        assert_eq!((next.caret_row, next.caret_col), (rows[0] + 1, 0));
        let back = extend(&doc, &after, next, Extend::Left, 10);
        assert_eq!((back.caret_row, back.caret_col), (rows[0], 5));
        // The page keys stop at the ends, and a column never passes a shorter line's end.
        let bottom = extend(&doc, &after, start, Extend::PageDown, 100);
        assert_eq!(bottom.caret_row, after.len() - 1);
        let top = extend(&doc, &after, bottom, Extend::PageUp, 100);
        assert_eq!(top.caret_row, 0);
        assert_eq!(top.anchor_row, rows[0]);
        let home = extend(&doc, &after, end, Extend::Home, 10);
        assert_eq!(home.caret_col, 0);
    }
}
