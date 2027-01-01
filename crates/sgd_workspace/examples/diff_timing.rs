//! Focused comparison timings on generated data. The old path walks each Unicode prefix and
//! searches the pane for collapsed rows. The current path reuses document indexes. No UI or disk.

use std::{hint::black_box, time::Instant};

use sgd_core::{PatchLine, PatchLineKind};
use sgd_model::{CHARACTER_STEP, Document, FILLER, Layout, MAX_SOURCE_ROWS};

fn measure(label: &str, a: impl Fn() -> usize, b: impl Fn() -> usize) {
    assert_eq!(a(), b());
    let mut samples = [Vec::new(), Vec::new()];
    for _ in 0..10 {
        for side in [0, 1, 1, 0] {
            let start = Instant::now();
            black_box(if side == 0 { a() } else { b() });
            samples[side].push(start.elapsed().as_nanos());
        }
    }
    let medians = samples.map(|mut times| {
        times.sort_unstable();
        (times[9] + times[10]) / 2
    });
    println!("{label} ns per batch, baseline {} indexed {}", medians[0], medians[1]);
}

fn main() {
    let patch = |kind, text: String, n| PatchLine { text: text.into(), kind, old_line: n, new_line: n };
    let long = "аб界🍎e\u{301}".repeat(16_384);
    let doc = Document::build(
        &[
            patch(PatchLineKind::Hunk, "@@ -1 +1 @@".into(), None),
            patch(PatchLineKind::Context, format!(" {long}"), Some(1)),
        ],
        MAX_SOURCE_ROWS,
    );
    let row = doc.row(doc.pane_rows(Layout::Unified, 0)[0]);
    let columns = row.character_count();
    let starts = (0..columns).step_by(CHARACTER_STEP).rev().take(128).collect::<Vec<_>>();
    measure(
        "128 horizontal positions",
        || {
            starts
                .iter()
                .map(|&col| {
                    let text = black_box(row.text());
                    let start = text.char_indices().nth(col).unwrap().0;
                    let end = text[start..].char_indices().nth(CHARACTER_STEP).map_or(text.len(), |(n, _)| start + n);
                    black_box(start) + end + text.chars().count()
                })
                .sum()
        },
        || {
            starts
                .iter()
                .map(|&col| {
                    let row = black_box(row);
                    black_box(row.byte_at(col)) + row.byte_at(col + CHARACTER_STEP) + row.character_count()
                })
                .sum()
        },
    );
    measure(
        "128 selection boundaries",
        || starts.iter().map(|&col| black_box(row.text()).char_indices().nth(col + 7).unwrap().0).sum(),
        || starts.iter().map(|&col| black_box(row).byte_at(col + 7)).sum(),
    );
    let mut lines = vec![patch(PatchLineKind::Hunk, "@@ -1,60000 +1,60000 @@".into(), None)];
    lines.extend((1..=60_000).map(|row| patch(PatchLineKind::Context, format!(" row {row}"), Some(row))));
    lines.push(patch(PatchLineKind::Hunk, "@@ -60020 +60020 @@".into(), None));
    lines.push(patch(PatchLineKind::Context, " end".into(), Some(60_020)));
    let doc = Document::build(&lines, MAX_SOURCE_ROWS);
    measure(
        "first hunk boundary lookup",
        || {
            let doc = black_box(&doc);
            doc.pane_rows(Layout::Split, 0)
                .iter()
                .enumerate()
                .filter(|&(_, &id)| id != FILLER && doc.row(id).is_note())
                .map(|(i, _)| i)
                .sum()
        },
        || black_box(&doc).bands(Layout::Split).iter().map(|&i| i as usize).sum(),
    );
}
