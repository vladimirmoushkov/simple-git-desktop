//! Find in comparison (new in Rust). Search the displayed rows, including both sides of
//! replacements but counting shared context once. Run on a worker, never during layout or paint.

use sgd_core::Cancel;
use sgd_model::{Document, FILLER, Layout};

/// Columns count rendered characters, like the comparison's selection. End is exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub pane: usize,
    pub row: usize,
    pub start: usize,
    pub end: usize,
}

// A one-letter query in a generated file must not allocate a result for every byte in the file.
const LIMIT: usize = 20_000;

#[derive(Default)]
pub struct Matches {
    hits: Vec<Match>,
    more: bool,
    position: usize,
    /// The search stopped by an error: it has no matches to show, and it does not say "No matches".
    failure: Option<String>,
}

impl Matches {
    pub fn current(&self) -> Option<Match> {
        self.hits.get(self.position).copied()
    }

    pub fn step(&mut self, previous: bool) {
        let n = self.hits.len();
        if n > 0 {
            self.position = (self.position + if previous { n - 1 } else { 1 }) % n;
        }
    }

    /// A search that did not finish: no hit, and a status that says why.
    pub fn failed(reason: impl Into<String>) -> Self {
        Self { failure: Some(reason.into()), ..Self::default() }
    }

    pub fn status(&self) -> String {
        if let Some(reason) = &self.failure {
            return reason.clone();
        }
        if self.hits.is_empty() {
            return "No matches".into();
        }
        let suffix = if self.more { "+" } else { "" };
        format!("{} / {}{suffix}", self.position + 1, self.hits.len())
    }
}

/// A literal, case-insensitive search in reading order. Fold each character independently so
/// offsets still refer to the displayed columns when case conversion changes a character's length.
pub fn find(doc: &Document, layout: Layout, query: &str, cancel: &Cancel) -> Matches {
    let mut result = Matches::default();
    if query.is_empty() {
        return result;
    }
    let query: String = query.chars().flat_map(char::to_lowercase).collect();
    let before = doc.pane_rows(layout, 0);
    let after = doc.pane_rows(layout, 1);
    let mut folded = String::new();
    let mut offsets = Vec::new();
    for (row, &left) in before.iter().enumerate() {
        if cancel.is_cancelled() {
            return Matches::default();
        }
        for (pane, id) in [left, after[row]].into_iter().enumerate() {
            if id == FILLER || (pane == 1 && id == left) {
                continue;
            }
            let line = doc.row(id);
            if line.is_note() {
                continue;
            }
            let text = line.text();
            folded.clear();
            offsets.clear();
            if text.is_ascii() {
                folded.push_str(text);
                folded.make_ascii_lowercase();
            } else {
                for c in text.chars() {
                    offsets.push(folded.len());
                    folded.extend(c.to_lowercase());
                }
            }
            let column = |at| {
                if offsets.is_empty() { at } else { offsets.partition_point(|&offset| offset < at) }
            };
            for (at, _) in folded.match_indices(query.as_str()) {
                if result.hits.len() == LIMIT {
                    result.more = true;
                    return result;
                }
                let start = if offsets.is_empty() { at } else { offsets.partition_point(|&i| i <= at) - 1 };
                result.hits.push(Match { pane, row, start, end: column(at + query.len()) });
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use sgd_core::{PatchLine, PatchLineKind};

    fn document(text: &str) -> Document {
        let patch = [
            PatchLine { text: "@@ -1,2 +1,2 @@".into(), kind: PatchLineKind::Hunk, old_line: None, new_line: None },
            PatchLine {
                text: format!(" {text}").into(),
                kind: PatchLineKind::Context,
                old_line: Some(1),
                new_line: Some(1),
            },
            PatchLine { text: "-old apple".into(), kind: PatchLineKind::Removed, old_line: Some(2), new_line: None },
            PatchLine { text: "+new apple".into(), kind: PatchLineKind::Added, old_line: None, new_line: Some(2) },
        ];
        Document::build(&patch, sgd_model::MAX_SOURCE_ROWS)
    }

    #[test]
    fn visits_both_versions_and_counts_shared_context_once() {
        let doc = document("APPLE apple");
        for layout in [Layout::Split, Layout::Stacked, Layout::Unified] {
            let mut found = find(&doc, layout, "Apple", &Cancel::new());
            assert_eq!(found.status(), "1 / 4");
            found.step(true);
            assert_eq!(found.status(), "4 / 4");
            assert_eq!(found.current().unwrap().pane, usize::from(layout != Layout::Unified));
            found.step(false);
            assert_eq!(found.current().unwrap().start, 0);
            found.step(false);
            assert_eq!(found.current().unwrap().start, 6);
        }
    }

    #[test]
    fn unicode_matches_report_rendered_columns_and_cancelled_queries_return_nothing() {
        let doc = document("İ🍎 ДЪБ");
        let cancel = Cancel::new();
        let hits = find(&doc, Layout::Split, "дъб", &cancel);
        assert_eq!(hits.current(), Some(Match { row: 0, pane: 0, start: 3, end: 6 }));
        cancel.cancel();
        assert_eq!(find(&doc, Layout::Split, "apple", &cancel).current(), None);
    }

    #[test]
    fn a_search_that_failed_has_no_hit_and_does_not_say_there_are_no_matches() {
        let failed = Matches::failed("The search failed: internal error");
        assert_eq!(failed.current(), None);
        assert_eq!(failed.status(), "The search failed: internal error");
        assert_eq!(Matches::default().status(), "No matches");
    }

    #[test]
    fn a_repeated_character_has_a_bounded_result() {
        let hits = find(&document(&"a".repeat(LIMIT + 10)), Layout::Unified, "a", &Cancel::new());
        assert_eq!(hits.hits.len(), LIMIT);
        assert_eq!(hits.status(), "1 / 20000+");
    }
}
