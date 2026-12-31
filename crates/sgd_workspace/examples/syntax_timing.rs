//! Times the syntax colouring of large generated files: `cargo run --example syntax_timing --profile dev-opt -p
//! sgd_workspace` (add `-- 20000` for another line count). The patch lines carry their diff prefix (space, `-`, `+`). Each language's file is built as a comparison of a file
//! against itself with a few changed lines, then coloured as the comparison workflow does (both sides parsed, then
//! the rows mapped). Prints the best and the median of 7 runs, in milliseconds.

use std::time::Instant;

use sgd_core::{PatchLine, PatchLineKind};
use sgd_model::{Document, MAX_SOURCE_ROWS};
use sgd_workspace::syntax;

fn csharp(lines: usize) -> String {
    let mut text = String::from(
        "using System;\nusing System.Collections.Generic;\nusing System.Linq;\n\nnamespace Demo.Generated\n{\n",
    );
    let mut n = 0;
    while text.lines().count() < lines {
        text.push_str(&format!(
            "    /// <summary>Holds item {n}.</summary>\n    public sealed class Item{n} : IComparable<Item{n}>\n    {{\n        private readonly Dictionary<string, int> _counts = new();\n        public string Name {{ get; init; }} = \"item-{n}\";\n\n        public int Total(IEnumerable<int> values, int limit = 42)\n        {{\n            // sum what fits under the limit\n            var sum = 0;\n            foreach (var value in values.Where(v => v < limit))\n            {{\n                sum += value * 3;\n            }}\n            return Math.Max(sum, 0x1F) + (int)1.5;\n        }}\n\n        public int CompareTo(Item{n}? other) => string.CompareOrdinal(Name, other?.Name);\n    }}\n\n"
        ));
        n += 1;
    }
    text.push_str("}\n");
    text
}

fn typescript(lines: usize) -> String {
    let mut text = String::from("import { readFile } from 'fs/promises';\n\n");
    let mut n = 0;
    while text.lines().count() < lines {
        text.push_str(&format!(
            "/** Describes entry {n}. */\nexport interface Entry{n} {{\n  readonly id: number;\n  name?: string;\n}}\n\nexport async function load{n}(path: string, retries = 3): Promise<Entry{n}[]> {{\n  // read and parse\n  const raw = await readFile(path, 'utf8');\n  const items: Entry{n}[] = JSON.parse(raw);\n  return items.filter((item) => item.id > {n} && item.name !== undefined).map((item) => ({{ ...item, name: `${{item.name}}-{n}` }}));\n}}\n\nexport class Store{n}<T extends Entry{n}> {{\n  private cache = new Map<number, T>();\n  get(id: number): T | undefined {{\n    return this.cache.get(id);\n  }}\n}}\n\n"
        ));
        n += 1;
    }
    text
}

fn comparison(text: &str) -> Document {
    let mut patch =
        vec![PatchLine { text: String::new().into(), kind: PatchLineKind::Hunk, old_line: None, new_line: None }];
    let (mut old, mut new) = (0u32, 0u32);
    for (index, line) in text.lines().enumerate() {
        if index % 500 == 250 {
            old += 1;
            patch.push(PatchLine {
                text: format!("-{line}").into(),
                kind: PatchLineKind::Removed,
                old_line: Some(old),
                new_line: None,
            });
            new += 1;
            patch.push(PatchLine {
                text: format!("+{line} // changed").into(),
                kind: PatchLineKind::Added,
                old_line: None,
                new_line: Some(new),
            });
        } else {
            old += 1;
            new += 1;
            patch.push(PatchLine {
                text: format!(" {line}").into(),
                kind: PatchLineKind::Context,
                old_line: Some(old),
                new_line: Some(new),
            });
        }
    }
    Document::build(&patch, MAX_SOURCE_ROWS)
}

fn time(label: &str, path: &str, text: &str) {
    let document = comparison(text);
    let mut runs = Vec::new();
    let mut spans = 0;
    for _ in 0..7 {
        let started = Instant::now();
        let tokens = syntax::colour(&document, path, None, Some(text), Some(text));
        runs.push(started.elapsed().as_secs_f64() * 1000.0);
        spans = tokens.map_or(0, |t| (0..document.source_count() as u32).map(|row| t.spans(row).len()).sum());
    }
    runs.sort_by(f64::total_cmp);
    println!(
        "{label:12} {:6} lines  best {:7.1} ms  median {:7.1} ms  ({} rows, {spans} spans)",
        text.lines().count(),
        runs[0],
        runs[3],
        document.source_count()
    );
}

fn main() {
    let lines = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(10_000);
    time("C#", "Generated.cs", &csharp(lines));
    time("TypeScript", "generated.ts", &typescript(lines));
}
