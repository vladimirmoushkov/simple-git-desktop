//! Request-scoped diagnostic timings of the comparison reads (spec section 6, step 1). Off by default: nothing is
//! measured or written unless `SIMPLE_GIT_DESKTOP_COMPARISON_TIMINGS` names a file, and then one JSON line per event is
//! appended to it. A line has the request's number, its kind and a size bucket, times in milliseconds and counts. It
//! never has a path, file content, a commit id, a remote URL or a secret, so a trace can be attached to a report.
//!
//! Events, in the order one request produces them:
//! - `read` (the worker, when `ComparisonService::read` returns): `cache` (`hit`, `miss` or `uncached`, the last
//!   where the inputs changed during the read and the document was not kept), `onset_ms` (the request until the worker
//!   began), `patch_ms`, `document_ms` and `children` (Git programs the comparison started during the read).
//! - `rows` (the UI thread, when the document replaced the previous one): `applied_ms` from the request. The window is
//!   asked to draw at once, so this is the first-frame time to within one frame.
//! - `colour` (when the full-file colours arrive, or the selection moved on first): `colour_ms` from the document being
//!   shown, `children` started meanwhile, and `superseded`.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use sgd_core::DiffKind;

static SINK: OnceLock<Option<Mutex<File>>> = OnceLock::new();
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn sink() -> Option<&'static Mutex<File>> {
    SINK.get_or_init(|| {
        let path = std::env::var_os("SIMPLE_GIT_DESKTOP_COMPARISON_TIMINGS").filter(|p| !p.is_empty())?;
        let file = OpenOptions::new().create(true).append(true).open(path).ok()?;
        Some(Mutex::new(file))
    })
    .as_ref()
}

/// Whether the timings are being written (the variable is set and its file opened).
pub fn enabled() -> bool {
    sink().is_some()
}

/// A number for one request, for its events to share. 0 when the timings are off.
pub fn next_id() -> u64 {
    if enabled() { NEXT_ID.fetch_add(1, Ordering::Relaxed) } else { 0 }
}

/// What kind of comparison, without anything that names the file.
pub fn kind_name(kind: DiffKind) -> &'static str {
    match kind {
        DiffKind::Worktree => "unstaged",
        DiffKind::Index => "staged",
        DiffKind::Untracked => "untracked",
        DiffKind::Conflict => "conflict",
        DiffKind::Commit => "commit",
    }
}

/// The size of a document in rows, in buckets.
pub fn bucket(rows: usize) -> &'static str {
    match rows {
        0 => "empty",
        1..=100 => "up to 100 rows",
        101..=1_000 => "up to 1000 rows",
        1_001..=10_000 => "up to 10000 rows",
        _ => "over 10000 rows",
    }
}

/// Appends one event. `fields` are `"name":value` JSON members (numbers and fixed words only).
pub fn write(event: &str, id: u64, fields: &[(&str, Field)]) {
    let Some(sink) = sink() else { return };
    let mut line = format!("{{\"ev\":\"comparison.{event}\",\"id\":{id}");
    for (name, value) in fields {
        match value {
            Field::Number(number) => line.push_str(&format!(",\"{name}\":{number:.3}")),
            Field::Count(count) => line.push_str(&format!(",\"{name}\":{count}")),
            Field::Word(word) => line.push_str(&format!(",\"{name}\":\"{word}\"")),
            Field::Flag(flag) => line.push_str(&format!(",\"{name}\":{flag}")),
        }
    }
    line.push_str("}\n");
    if let Ok(mut file) = sink.lock() {
        let _ = file.write_all(line.as_bytes());
    }
}

/// One member of an event. Words are `&'static str`: nothing a user typed can reach a trace.
pub enum Field {
    Number(f64),
    Count(u64),
    Word(&'static str),
    Flag(bool),
}
