//! Port of `ComparisonAlignmentTests` and `ComparisonStateTests` (tests/SimpleGit.Workspace.Tests/
//! ComparisonAlignmentTests.cs and HistoryRulesTests.cs): the builder over hand-made patches, with no Git and no
//! GPUI.
//!
//! Deviations, all from the compact document: spans are byte ranges of the row text (C#: UTF-16 units; the same for
//! the ASCII text used here), and a row's spans are an empty slice where C# tells a paired row (an empty array) from
//! an unpaired one (null). `ReleaseRows` has no counterpart: a document past its bound is built without rows.

use sgd_core::{PatchLine, PatchLineKind};

use crate::document::display_columns;
use crate::inline::InlineScratch;
use crate::{Document, Layout, MAX_SOURCE_ROWS, NO_NEWLINE_NOTE, RowKind, Span, Status};

const NO_LIMIT: usize = MAX_SOURCE_ROWS;

fn header(text: &str) -> PatchLine {
    PatchLine { text: text.into(), kind: PatchLineKind::Header, old_line: None, new_line: None }
}

fn hunk(text: &str) -> PatchLine {
    PatchLine { text: text.into(), kind: PatchLineKind::Hunk, old_line: None, new_line: None }
}

fn context(text: &str, old: u32, new: u32) -> PatchLine {
    PatchLine {
        text: format!(" {text}").into(),
        kind: PatchLineKind::Context,
        old_line: Some(old),
        new_line: Some(new),
    }
}

fn removed(text: &str, old: u32) -> PatchLine {
    PatchLine { text: format!("-{text}").into(), kind: PatchLineKind::Removed, old_line: Some(old), new_line: None }
}

fn added(text: &str, new: u32) -> PatchLine {
    PatchLine { text: format!("+{text}").into(), kind: PatchLineKind::Added, old_line: None, new_line: Some(new) }
}

fn no_newline() -> PatchLine {
    PatchLine {
        text: "\\ No newline at end of file".into(),
        kind: PatchLineKind::Plain,
        old_line: None,
        new_line: None,
    }
}

fn build(lines: &[PatchLine]) -> Document {
    Document::build(lines, NO_LIMIT)
}

fn before(document: &Document) -> &[u32] {
    document.pane_rows(Layout::Split, 0)
}

fn after(document: &Document) -> &[u32] {
    document.pane_rows(Layout::Split, 1)
}

fn texts(document: &Document, ids: &[u32]) -> Vec<String> {
    ids.iter().map(|&id| document.row(id).text().to_string()).collect()
}

fn span(start: u32, len: u32) -> Span {
    Span { start, len }
}

// ---------------------------------------------------------------------------------------------- alignment

#[test]
fn replacement_pairs_removed_and_added_lines_on_the_same_split_row() {
    let document = build(&[
        header("diff --git a/f b/f"),
        hunk("@@ -1,3 +1,3 @@"),
        context("a", 1, 1),
        removed("value = 1", 2),
        added("value = 2", 2),
        context("c", 3, 3),
    ]);

    assert_eq!(before(&document).len(), 3);
    assert_eq!(before(&document).len(), after(&document).len());
    let (old, new) = (document.row(before(&document)[1]), document.row(after(&document)[1]));
    assert_eq!(old.text(), "value = 1");
    assert_eq!(new.text(), "value = 2");
    assert_eq!(old.kind(), RowKind::Removed);
    assert_eq!(new.kind(), RowKind::Added);
    // Only the changed character is highlighted.
    assert_eq!(old.spans(), [span(8, 1)]);
    assert_eq!(new.spans(), [span(8, 1)]);
    assert_eq!(document.blocks(Layout::Split), [1]);
    assert_eq!(document.additions, 1);
    assert_eq!(document.removals, 1);
    assert_eq!(document.status(), Status::Complete);
}

#[test]
fn unbalanced_change_gets_hatched_filler_on_the_shorter_side() {
    let document = build(&[
        hunk("@@ -1,2 +1,4 @@"),
        context("a", 1, 1),
        removed("old", 2),
        added("new 1", 2),
        added("new 2", 3),
        added("new 3", 4),
    ]);

    assert_eq!(before(&document).len(), 4);
    assert_eq!(after(&document).len(), 4);
    assert_ne!(before(&document)[1], crate::FILLER);
    assert_eq!(before(&document)[2], crate::FILLER);
    assert_eq!(before(&document)[3], crate::FILLER);
    for &id in &after(&document)[1..] {
        assert_eq!(document.row(id).kind(), RowKind::Added);
    }
    // C# also checks that only a removed line paired with an added one has inline spans (an empty array against
    // null); a span list is empty either way here, so only the unpaired rows are checked.
    assert!(document.row(after(&document)[2]).spans().is_empty());
}

#[test]
fn unified_lists_removed_lines_before_added_lines_per_block() {
    let document = build(&[
        hunk("@@ -1,3 +1,3 @@"),
        context("a", 1, 1),
        removed("b1", 2),
        removed("b2", 3),
        added("c1", 2),
        added("c2", 3),
    ]);

    assert_eq!(texts(&document, document.pane_rows(Layout::Unified, 0)), ["a", "b1", "b2", "c1", "c2"]);
    assert_eq!(document.blocks(Layout::Unified), [1]);
    // Removed lines come first in Git's patch but pair row for row in the split view.
    assert_eq!(texts(&document, before(&document)), ["a", "b1", "b2"]);
    assert_eq!(texts(&document, after(&document)), ["a", "c1", "c2"]);
}

#[test]
fn hunk_gap_becomes_a_note_with_the_hidden_line_count() {
    let document = build(&[
        hunk("@@ -1,2 +1,2 @@"),
        context("a", 1, 1),
        removed("b", 2),
        added("B", 2),
        hunk("@@ -20,2 +20,2 @@"),
        removed("x", 20),
        added("X", 20),
        context("y", 21, 21),
    ]);

    let notes: Vec<usize> =
        before(&document).iter().enumerate().filter(|&(_, &id)| document.row(id).is_note()).map(|(at, _)| at).collect();
    assert_eq!(notes.len(), 1);
    let note = document.row(before(&document)[notes[0]]);
    assert_eq!(note.hidden_lines(), 17);
    assert_eq!(note.text(), "17 unchanged lines");
    assert_eq!(after(&document)[notes[0]], note.id());
    assert_eq!(document.blocks(Layout::Split).len(), 2);
}

#[test]
fn missing_newline_marker_tags_the_line_it_follows_instead_of_adding_a_row() {
    // Git puts the marker between the removed and added sides of one edit: the old side's last line has none.
    let document = build(&[hunk("@@ -1 +1 @@"), removed("a", 1), no_newline(), added("b", 1)]);

    assert_eq!(before(&document).len(), 1);
    assert_eq!(document.row(before(&document)[0]).invisible_change(), Some(NO_NEWLINE_NOTE));
    assert_eq!(document.row(after(&document)[0]).invisible_change(), None);
    assert!(before(&document).iter().all(|&id| !document.row(id).is_note()));

    // CRLF → no terminator: the new side says so, not "CRLF → LF".
    let crlf = build(&[
        hunk("@@ -1,2 +1,2 @@"),
        context("keep\r", 1, 1),
        removed("last\r", 2),
        added("last", 2),
        no_newline(),
    ]);
    assert_eq!(crlf.row(before(&crlf)[1]).invisible_change(), None);
    assert_eq!(crlf.row(after(&crlf)[1]).invisible_change(), Some(NO_NEWLINE_NOTE));

    // An unchanged last line without a terminator on both sides shows nothing.
    let unchanged = build(&[
        hunk("@@ -1,2 +1,2 @@"),
        removed("first", 1),
        added("changed", 1),
        context("last", 2, 2),
        no_newline(),
    ]);
    assert_eq!(before(&unchanged).len(), 2);
    for &id in before(&unchanged).iter().chain(after(&unchanged)) {
        assert_eq!(unchanged.row(id).invisible_change(), None);
    }
    assert!(unchanged.pane_rows(Layout::Unified, 0).iter().all(|&id| !unchanged.row(id).is_note()));
}

#[test]
fn binary_patch_sets_the_message_without_rows() {
    let document =
        build(&[header("diff --git a/img.png b/img.png"), header("Binary files a/img.png and b/img.png differ")]);

    assert_eq!(document.message.as_deref(), Some("Binary file changed"));
    assert!(before(&document).is_empty());
}

#[test]
fn tabs_expand_to_four_column_stops_and_ascii_is_detected() {
    let document = build(&[hunk("@@ -1 +1 @@"), removed("\tx", 1), added("ab\ty", 1)]);

    assert_eq!(document.row(before(&document)[0]).text(), "    x");
    assert_eq!(document.row(after(&document)[0]).text(), "ab  y");
    assert!(document.row(after(&document)[0]).is_ascii());
}

#[test]
fn context_rows_are_shared_by_both_panes_and_recorded_once_as_sources() {
    let document = build(&[hunk("@@ -1,2 +1,2 @@"), context("a", 1, 1), removed("b", 2), added("c", 2)]);

    assert_eq!(before(&document)[0], after(&document)[0]);
    assert_eq!(document.source_count(), 3);
    assert_eq!(document.old_side(), [0, 1]);
    assert_eq!(document.new_side(), [0, 2]);
}

#[test]
fn large_replacement_run_spills_and_still_aligns() {
    const COUNT: u32 = 2000;
    let mut lines = vec![hunk(&format!("@@ -1,{COUNT} +1,{COUNT} @@"))];
    lines.extend((1..=COUNT).map(|index| removed(&format!("old {index}"), index)));
    lines.extend((1..=COUNT).map(|index| added(&format!("new {index}"), index)));

    let document = build(&lines);

    assert_eq!(before(&document).len(), COUNT as usize);
    assert_eq!(document.row(before(&document)[1499]).text(), "old 1500");
    assert_eq!(document.row(after(&document)[1499]).text(), "new 1500");
    assert_eq!(document.pane_rows(Layout::Unified, 0).len(), 2 * COUNT as usize);
}

/// C#: `ComparisonBuilder.InlineDifference(before, after, minimumSimilarity)`; the spans are char ranges.
type Marks = Vec<(usize, usize)>;

fn inline_difference(before: &str, after: &str, minimum_similarity: f64) -> (Marks, Marks) {
    let (before, after): (Vec<char>, Vec<char>) = (before.chars().collect(), after.chars().collect());
    let mut scratch = InlineScratch::default();
    scratch.difference(&before, &after, minimum_similarity);
    (scratch.before_spans.clone(), scratch.after_spans.clone())
}

#[test]
fn inline_difference_marks_an_inserted_argument() {
    let (before, after) =
        inline_difference("var total = sum(a, b);", "var total = sum(a, c, b);", crate::inline::INLINE_SIMILARITY);
    assert!(before.is_empty());
    assert_eq!(after, [(19, 3)]);
}

// ---------------------------------------------------------------------------------------------- state

#[test]
fn a_rename_without_changes_has_a_notice_and_no_rows() {
    let document = build(&[
        header("diff --git a/old.md b/new.md"),
        header("similarity index 100%"),
        header("rename from old.md"),
        header("rename to new.md"),
    ]);
    assert_eq!(document.notice().as_deref(), Some("File renamed without changes"));
    assert!(document.header.is_rename());
    assert_eq!(document.header.similarity, Some(100));
    assert_eq!(document.header.renamed_from.as_deref(), Some("old.md"));
}

#[test]
fn a_rename_with_changes_shows_rows_and_no_notice() {
    let document = build(&[
        header("diff --git a/old.cs b/new.cs"),
        header("similarity index 90%"),
        header("rename from old.cs"),
        header("rename to new.cs"),
        hunk("@@ -1 +1 @@"),
        removed("a", 1),
        added("b", 1),
    ]);
    assert_eq!(document.notice(), None);
    assert_eq!(before(&document).len(), 1);
    assert_eq!(document.header.similarity, Some(90));
}

#[test]
fn mode_submodule_binary_and_empty_files_have_their_own_notices() {
    assert_eq!(
        build(&[header("diff --git a/s b/s"), header("old mode 100644"), header("new mode 100755")])
            .notice()
            .as_deref(),
        Some("File mode changed from 100644 to 100755")
    );
    let submodule = build(&[
        header("diff --git a/lib b/lib"),
        header("index 1111111111..2222222222 160000"),
        hunk("@@ -1 +1 @@"),
        removed("Subproject commit 1111111111", 1),
        added("Subproject commit 2222222222", 1),
    ]);
    assert_eq!(submodule.notice().as_deref(), Some("Submodule changed · 11111111 → 22222222"));
    assert_eq!(
        build(&[
            header("diff --git a/i.png b/i.png"),
            header("new file mode 100644"),
            header("Binary files /dev/null and b/i.png differ")
        ])
        .notice()
        .as_deref(),
        Some("Binary file added")
    );
    assert_eq!(
        build(&[header("diff --git a/e b/e"), header("new file mode 100644"), header("index 0000000..e69de29")])
            .notice()
            .as_deref(),
        Some("Empty file added")
    );
    assert_eq!(
        build(&[header("diff --git a/e b/e"), header("deleted file mode 100644")]).notice().as_deref(),
        Some("Empty file deleted")
    );
}

/// The two parts of a patch of a path that is another kind of thing now: what was there, with its mode, and what is there.
fn parts(old: (&str, &[PatchLine]), new: (&str, &[PatchLine])) -> Document {
    let mut lines = vec![header("diff --git a/l b/l"), header(&format!("deleted file mode {}", old.0))];
    lines.extend([header("index 814f4a4..0000000"), hunk("@@ -1,2 +0,0 @@")]);
    lines.extend_from_slice(old.1);
    lines.extend([header("diff --git a/l b/l"), header(&format!("new file mode {}", new.0))]);
    lines.extend([header("index 0000000..cce59c2"), hunk("@@ -0,0 +1,2 @@")]);
    lines.extend_from_slice(new.1);
    build(&lines)
}

/// A file that became something of `mode` with the line `text`, and the reverse, each with its lines before and after.
fn both_ways<'a>(mode: &str, text: &'a str) -> [(Document, Vec<&'a str>, Vec<&'a str>); 2] {
    let end = if mode == "120000" { vec![no_newline()] } else { Vec::new() };
    let gone = [vec![removed(text, 1)], end.clone()].concat();
    let made = [vec![added(text, 1)], end].concat();
    let from_file = parts(("100644", &[removed("one", 1), removed("two", 2)]), (mode, &made));
    let to_file = parts((mode, &gone), ("100644", &[added("one", 1), added("two", 2)]));
    [(from_file, vec!["one", "two"], vec![text]), (to_file, vec![text], vec!["one", "two"])]
}

/// Git deletes what was there and adds what is there, and both are shown.
fn shows_both_parts(mode: &str, text: &str) {
    for (document, old, new) in both_ways(mode, text) {
        assert_eq!(document.notice(), None);
        assert_eq!(document.state_label().as_deref(), Some("Type changed"));
        assert_eq!((document.removals as usize, document.additions as usize), (old.len(), new.len()));
        assert_eq!(texts(&document, document.old_side()), old);
        assert_eq!(texts(&document, document.new_side()), new);
        // nothing stands beside a line of the other part
        assert_eq!((document.row_count(Layout::Split), document.row_count(Layout::Unified)), (3, 3));
    }
}

#[test]
fn a_file_that_became_a_link_shows_both_parts() {
    shows_both_parts("120000", "goal");
    let new =
        build(&[header("diff --git a/l b/l"), header("new file mode 120000"), hunk("@@ -0,0 +1 @@"), added("goal", 1)]);
    assert_eq!(new.state_label().as_deref(), Some("Added"), "one part stays what it is");
}

#[test]
fn a_file_that_became_a_submodule_shows_both_parts() {
    shows_both_parts("160000", "Subproject commit 1111111111111111111111111111111111111111");
}

/// The second part begins at its own line 1: no lines were left out before it.
#[test]
fn nothing_unchanged_is_told_between_the_two_parts() {
    for (document, old, new) in both_ways("120000", "goal") {
        assert!(document.bands(Layout::Split).is_empty() && document.bands(Layout::Unified).is_empty());
        assert_eq!(texts(&document, document.pane_rows(Layout::Unified, 0)), [old, new].concat());
    }
}

/// The text of a link never ends in a line feed, which is not worth a word. That of a file is.
#[test]
fn a_file_in_the_place_of_a_link_keeps_the_note_on_its_end() {
    let from_link =
        parts(("120000", &[removed("goal", 1), no_newline()]), ("100644", &[added("one", 1), no_newline()]));
    let to_link = parts(("100644", &[removed("one", 1), no_newline()]), ("120000", &[added("goal", 1), no_newline()]));
    let note = |document: &Document, side: &[u32]| document.row(side[0]).invisible_change().map(str::to_string);
    let file_only = [None, Some(NO_NEWLINE_NOTE.to_string())];
    assert_eq!([note(&from_link, from_link.old_side()), note(&from_link, from_link.new_side())], file_only);
    assert_eq!([note(&to_link, to_link.new_side()), note(&to_link, to_link.old_side())], file_only);
}

/// A binary file has no lines to show beside those of the link: the notice says what became what.
#[test]
fn a_binary_file_that_became_another_kind_of_thing_says_so() {
    for (mode, kind) in [("120000", "symbolic link"), ("160000", "submodule")] {
        let from_file = build(&[
            header("diff --git a/l b/l"),
            header("deleted file mode 100644"),
            header("Binary files a/l and /dev/null differ"),
            header("diff --git a/l b/l"),
            header(&format!("new file mode {mode}")),
            hunk("@@ -0,0 +1 @@"),
            added("goal", 1),
        ]);
        assert_eq!(from_file.notice(), Some(format!("Type changed from binary file to {kind}")));
        let to_file = build(&[
            header("diff --git a/l b/l"),
            header(&format!("deleted file mode {mode}")),
            hunk("@@ -1 +0,0 @@"),
            removed("goal", 1),
            header("diff --git a/l b/l"),
            header("new file mode 100644"),
            header("Binary files /dev/null and b/l differ"),
        ]);
        assert_eq!(to_file.notice(), Some(format!("Type changed from {kind} to binary file")));
        assert_eq!(to_file.state_label().as_deref(), Some("Type changed"));
    }
}

#[test]
fn line_ending_and_tab_changes_get_a_tag_instead_of_an_empty_highlight() {
    let crlf = build(&[hunk("@@ -1 +1 @@"), removed("same\r", 1), added("same", 1)]);
    let old = crlf.row(before(&crlf)[0]);
    assert_eq!(old.invisible_change(), Some("CRLF → LF"));
    assert_eq!(old.text(), "same");
    assert!(old.carriage_return());
    assert!(crlf.row(after(&crlf)[0]).spans().is_empty());

    let unknown = build(&[hunk("@@ -1 +1 @@"), removed("same", 1), added("same", 1)]);
    assert_eq!(unknown.row(after(&unknown)[0]).invisible_change(), Some("line ending"));

    let tabs = build(&[hunk("@@ -1 +1 @@"), removed("\tx", 1), added("    x", 1)]);
    assert_eq!(tabs.row(after(&tabs)[0]).invisible_change(), Some("tabs ⇄ spaces"));
}

#[test]
fn a_comparison_past_the_row_bound_stops_as_too_large_and_releases_its_rows() {
    // The production bound is 500,000 lines; this document gets 100 (the bound is an argument, so no shared state).
    assert_eq!(MAX_SOURCE_ROWS, 500_000);
    let mut lines = vec![hunk("@@ -1,300 +1,300 @@")];
    lines.extend((1..=300).map(|index| removed(&format!("old {index}"), index)));
    lines.extend((1..=300).map(|index| added(&format!("new {index}"), index)));
    let document = Document::build(&lines, 100);
    assert_eq!(document.status(), Status::TooLarge);
    // C# keeps the rows read so far until `ReleaseRows`; the Rust document never keeps any (see the module comment).
    assert!(document.source_count() <= 100);
    assert!(before(&document).is_empty());
    assert_eq!(document.source_count(), 0);
    assert_eq!(document.estimated_bytes, 0);
}

#[test]
fn wide_characters_count_two_columns() {
    assert_eq!(display_columns("東京ab"), 6);
    assert_eq!(display_columns("e\u{301}ab"), 3); // a combining accent takes no column
    let wide = "東".repeat(10_000);
    let document = build(&[hunk("@@ -0,0 +1 @@"), added(&wide, 1)]);
    assert_eq!(document.max_columns, 20_000);
    assert_eq!(document.row(after(&document)[0]).text().chars().count(), 10_000);
}

/// A small deterministic generator (C# seeds `Random(7)`): the same words and lengths every run.
struct Random(u64);

impl Random {
    fn next(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % bound
    }
}

#[test]
fn intra_line_marks_are_ordered_and_leave_the_same_text_on_both_sides() {
    let mut random = Random(7);
    const WORDS: [&str; 17] = [
        "alpha", "beta", "attempt", "attempts", "x", "0", "30", "(", ")", ";", " ", "  ", "=", ".", "TryWater", "東京",
        "é",
    ];
    let line = |random: &mut Random| -> String {
        let count = random.next(30);
        (0..count).map(|_| WORDS[random.next(WORDS.len())]).collect()
    };
    for _ in 0..5_000 {
        let old = line(&mut random);
        let new = if random.next(4) == 0 { old.clone() } else { line(&mut random) };
        // No similarity cutoff: every pair is marked, so what is left unmarked must be the same text.
        let (old_spans, new_spans) = inline_difference(&old, &new, 0.0);
        assert_eq!(unmarked(&old, &old_spans), unmarked(&new, &new_spans), "{old:?} / {new:?}");
        if old == new {
            assert!(old_spans.is_empty() && new_spans.is_empty());
        }
    }

    // The text outside the marks, without blanks (a mark may take in the blanks between two changes).
    fn unmarked(text: &str, spans: &[(usize, usize)]) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::new();
        let mut position = 0;
        for &(start, len) in spans {
            assert!(len > 0 && start >= position && start + len <= chars.len());
            // A mark never separates a combining mark from its letter.
            assert!(!(start < chars.len() && chars[start] == '\u{301}'));
            let end = start + len;
            assert!(!(end < chars.len() && chars[end] == '\u{301}'));
            out.extend(&chars[position..start]);
            position = end;
        }
        out.extend(&chars[position..]);
        out.chars().filter(|c| !c.is_whitespace()).collect()
    }
}

#[test]
fn intra_line_marks_follow_words() {
    // (before, after, the marked parts of before, the marked parts of after), `|` between parts.
    let cases: [(&str, &str, &str, &str); 10] = [
        // A changed word is marked whole on both sides.
        ("for (var attempt = 0;", "for (var attempts = 0;", "attempt", "attempts"),
        ("return FromSeconds(5);", "return FromSeconds(30);", "5", "30"),
        // An insertion inside a line marks only what was inserted.
        ("// Water every tree.", "// Water every tree, then wait.", "", ", then wait"),
        ("    indent", "        indent", "", "    "),
        // Changes separated only by blanks read as one mark.
        ("call(one two, x);", "call(three four, x);", "one two", "three four"),
        // A long word that mostly stays keeps the common part unmarked.
        ("ReadSettingsAsync(path)", "ReadSettings2Async(path, token)", "", "2|, token"),
        ("var x = LoadRepositoryState();", "var x = LoadWorktreeState();", "LoadRepositoryState", "LoadWorktreeState"),
        ("var x = LoadRepositoryStateAsync();", "var x = LoadWorktreeStateAsync();", "Repository", "Worktree"),
        // Lines with almost nothing in common are not marked at all.
        ("    TryWater();", "    for (var attempt = 0; attempt < 3; attempt++)", "", ""),
        ("alpha beta", "gamma delta", "", ""),
    ];
    let marked = |text: &str, spans: &[(usize, usize)]| -> String {
        let chars: Vec<char> = text.chars().collect();
        spans
            .iter()
            .map(|&(start, len)| chars[start..start + len].iter().collect::<String>())
            .collect::<Vec<_>>()
            .join("|")
    };
    for (old, new, old_marks, new_marks) in cases {
        let (old_spans, new_spans) = inline_difference(old, new, crate::inline::INLINE_SIMILARITY);
        assert_eq!(marked(old, &old_spans), old_marks, "{old:?} → {new:?}, before");
        assert_eq!(marked(new, &new_spans), new_marks, "{old:?} → {new:?}, after");
    }
}

#[test]
fn a_ten_thousand_character_line_aligns_and_diffs_without_the_lcs_budget() {
    let old = "a".repeat(12_000);
    let new = format!("{}b{}", &old[..6_000], &old[6_001..]);
    let document = build(&[hunk("@@ -1 +1 @@"), removed(&old, 1), added(&new, 1)]);
    assert_eq!(document.row(after(&document)[0]).spans(), [span(6_000, 1)]);
    assert_eq!(document.max_columns, 12_000);
}

#[test]
fn long_unicode_rows_map_chunk_boundaries_without_confusing_wide_characters_with_offsets() {
    for text in ["a".repeat(513), "з".repeat(512), "a界🍎e\u{301}".repeat(103), "α".repeat(65)] {
        let doc = build(&[hunk("@@ -1 +1 @@"), context(&text, 1, 1)]);
        let row = doc.row(before(&doc)[0]);
        assert_eq!(row.columns(), display_columns(&text));
        assert_eq!(row.character_count(), text.chars().count());
        for (index, (byte, _)) in text.char_indices().enumerate() {
            assert_eq!(row.byte_at(index), byte);
            assert_eq!(row.character_at(byte), index);
        }
        assert_eq!(row.byte_at(row.character_count()), text.len());
        assert_eq!(row.byte_at(usize::MAX), text.len());
        assert_eq!(row.character_at(usize::MAX), row.character_count());
    }
}

#[test]
fn band_positions_match_each_layout_after_a_replacement() {
    let doc = build(&[
        hunk("@@ -1 +1,2 @@"),
        removed("old", 1),
        added("new", 1),
        added("extra", 2),
        hunk("@@ -20 +21 @@"),
        context("end", 20, 21),
    ]);
    for layout in [Layout::Split, Layout::Stacked, Layout::Unified] {
        let expected = doc
            .pane_rows(layout, 0)
            .iter()
            .enumerate()
            .filter(|&(_, &id)| id != crate::FILLER && doc.row(id).is_note())
            .map(|(i, _)| i as u32)
            .collect::<Vec<_>>();
        assert!(!expected.is_empty());
        assert_eq!(doc.bands(layout), expected);
    }
}
