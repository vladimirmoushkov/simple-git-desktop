//! Scratch driver: builds a document from a `git diff` text file (parsed like C# `ParsePatchAsync`) and prints
//! its statistics, or with `--dump` its Split rows. `cargo run -p sgd_model --example model_dump --release -- patch.txt [--dump]`

use sgd_core::{PatchLine, PatchLineKind};
use sgd_model::{Document, FILLER, Layout, MAX_SOURCE_ROWS};

pub fn parse_patch(text: &str) -> Vec<PatchLine> {
    let (mut old_line, mut new_line, mut old_rem, mut new_rem) = (0u32, 0u32, 0u32, 0u32);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let line = raw;
        if let Some(rest) = line.strip_prefix("@@ -") {
            let parse = |s: &str| -> (u32, u32) {
                let mut it = s.split(',');
                let a = it.next().unwrap_or("0").parse().unwrap_or(0);
                let b = it.next().map(|v| v.parse().unwrap_or(0)).unwrap_or(1);
                (a, b)
            };
            let mut parts = rest.split(' ');
            let (o, oc) = parse(parts.next().unwrap_or(""));
            let (n, nc) = parse(parts.next().unwrap_or("").trim_start_matches('+'));
            old_line = o;
            old_rem = oc;
            new_line = n;
            new_rem = nc;
            out.push(PatchLine {
                text: line.to_string().into(),
                kind: PatchLineKind::Hunk,
                old_line: None,
                new_line: None,
            });
        } else if !line.is_empty() && (old_rem > 0 || new_rem > 0) {
            match line.as_bytes()[0] {
                b'+' => {
                    new_rem -= 1;
                    out.push(PatchLine {
                        text: line.into(),
                        kind: PatchLineKind::Added,
                        old_line: None,
                        new_line: Some(new_line),
                    });
                    new_line += 1;
                }
                b'-' => {
                    old_rem -= 1;
                    out.push(PatchLine {
                        text: line.into(),
                        kind: PatchLineKind::Removed,
                        old_line: Some(old_line),
                        new_line: None,
                    });
                    old_line += 1;
                }
                b' ' => {
                    old_rem -= 1;
                    new_rem -= 1;
                    out.push(PatchLine {
                        text: line.into(),
                        kind: PatchLineKind::Context,
                        old_line: Some(old_line),
                        new_line: Some(new_line),
                    });
                    old_line += 1;
                    new_line += 1;
                }
                _ => out.push(PatchLine {
                    text: line.into(),
                    kind: PatchLineKind::Plain,
                    old_line: None,
                    new_line: None,
                }),
            }
        } else if !line.is_empty() {
            let kind = if line.starts_with('\\') { PatchLineKind::Plain } else { PatchLineKind::Header };
            out.push(PatchLine { text: line.into(), kind, old_line: None, new_line: None });
        }
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let text = std::fs::read(&args[1]).unwrap();
    let text = String::from_utf8_lossy(&text);
    let read = std::time::Instant::now();
    let patch = parse_patch(&text);
    let parse_ms = read.elapsed().as_secs_f64() * 1000.0;
    let doc = Document::build(&patch, MAX_SOURCE_ROWS);
    println!(
        "patch lines {}, parse {:.1} ms, build {:.1} ms, status {:?}, split rows {}, unified rows {}, blocks {}/{}, +{} -{}, max cols {}, bytes est {} MB",
        patch.len(),
        parse_ms,
        doc.build_ms,
        doc.status(),
        doc.row_count(Layout::Split),
        doc.row_count(Layout::Unified),
        doc.blocks(Layout::Split).len(),
        doc.blocks(Layout::Unified).len(),
        doc.additions,
        doc.removals,
        doc.max_columns,
        doc.estimated_bytes / 1_000_000
    );
    println!("notice {:?} state {:?}", doc.notice(), doc.state_label());
    if args.iter().any(|a| a == "--dump") {
        let layout = if args.iter().any(|a| a == "--unified") { Layout::Unified } else { Layout::Split };
        let n = doc.row_count(layout);
        for i in 0..n.min(400) {
            let side = |pane: usize| -> String {
                let id = doc.pane_rows(layout, pane)[i];
                if id == FILLER {
                    return "~".into();
                }
                let r = doc.row(id);
                let spans: Vec<String> = r.spans().iter().map(|s| format!("{}+{}", s.start, s.len)).collect();
                format!(
                    "{}:{:?}:{}{}{}",
                    r.old_line().max(r.new_line()),
                    r.kind(),
                    r.text(),
                    if spans.is_empty() { String::new() } else { format!(" [{}]", spans.join(",")) },
                    r.invisible_change().map(|n| format!(" <{n}>")).unwrap_or_default()
                )
            };
            if layout == Layout::Unified {
                println!("{i:4} {}", side(0));
            } else {
                println!("{i:4} {} || {}", side(0), side(1));
            }
        }
    }
}
