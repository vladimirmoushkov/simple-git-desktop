//! A file the engine writes is closed with its error (`src/written.rs`): on a full network disk "no space" can come first
//! from there, and `File`'s drop and `std::fs::write` keep it to themselves. This test reads the sources (without their
//! tests) and finds
//!
//! 1. every `fs::write` and `File::create`: use `written::write`, or `written::finish` for a file that is open;
//! 2. every function that opens a file for writing and neither closes it through `written` nor flushes it (`sync_all`
//!    or `flush::file`, after which nothing is left to fail).
//!
//! A place where the error means nothing is entered below with the reason. The sources are formatted (CI checks that), so
//! a function's body is what is indented deeper than its first line.

use std::path::{Path, PathBuf};

/// File below `src`, function, reason.
const HARMLESS: &[(&str, &str, &str)] = &[
    ("lfs/ahead.rs", "place", "nothing is written: only the date of the file is set"),
    ("lfs/part.rs", "hold", PART),
    ("lfs/part.rs", "open", PART),
    ("lfs/store.rs", "open_to_flush", "nothing is written: Windows flushes only what is open for writing"),
    ("lfs/waiting.rs", "copy", "`Waiting` holds the open file; `into_object` and `release` close it with its error"),
    ("locations.rs", "write_cache", COMMAND),
    ("native_write/config_text.rs", "begin_file", LOCK),
    ("native_write/flush.rs", "flush", "an empty file, there only for its flush"),
    ("native_write/half_made.rs", "remove_half_made", "an empty lock file; nothing is ever written into it"),
    ("native_write/index_txn.rs", "create_new", OPENER),
    ("native_write/lock_file.rs", "create_exclusive", OPENER),
    ("native_write/sharing.rs", "open_log", OPENER),
    ("network_refs.rs", "log_followed_head", LOG),
    ("network_stage.rs", "create", MARKER),
    ("network_stage.rs", "marker_state", MARKER),
    ("ref_store/head.rs", "log", LOG),
    ("ref_store/head.rs", "take_in", LOCK),
    ("ref_store/logs.rs", "record_reset_line", LOG),
    ("ref_store/refs.rs", "create_lock", LOCK),
    ("ref_store/stash_log.rs", "take", LOCK),
    ("revisions.rs", "create_lock", COMMAND),
    ("ssh_askpass/pipe.rs", "open", "a named pipe to the helper of ssh, not a file: nothing is kept in it"),
    ("throttle/main.rs", "run", "a program of the tests"),
];

const COMMAND: &str = "the command route only, which the built-in engine does not take";

const LOCK: &str = "an empty lock file; what is written into it later is flushed";
const LOG: &str = "a line added to a reflog after the reference has moved";
const MARKER: &str =
    "names a clone that is running, for a later start that clears up after it; it holds nothing of the repository";
const PART: &str =
    "a part that is read and hashed again before anybody goes on with it; `finish` flushes and closes it";
const OPENER: &str = "gives the open file to its caller";

const WRITES: &[&str] = &["fs::write(", "File::create("];
const OPENS: &[&str] = &[".write(true)", ".append(true)", "create_exclusive(", "open_log("];
const CLOSES: &[&str] = &["written::close(", "written::finish(", "sync_all()", "flush::file("];

/// The functions of `text` that write a file and do not look at how it was closed.
fn careless(text: &str) -> Vec<(usize, String)> {
    let mut lines: Vec<&str> = text.lines().collect();
    let tests = |pair: &[&str]| pair[0].starts_with("#[cfg(") && pair[0].contains("test") && pair[1].contains("mod ");
    if let Some(at) = lines.windows(2).position(|pair| tests(pair) && pair[1].ends_with('{')) {
        lines.truncate(at);
    }
    let code = |line: &str| line.split("//").next().unwrap_or("").to_string();
    let depth = |line: &str| line.len() - line.trim_start().len();
    let mut found = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        let line = code(line);
        let writes = WRITES.iter().any(|word| line.contains(word));
        if !writes && !OPENS.iter().any(|word| line.contains(word)) {
            continue;
        }
        let begins = |other: &str| {
            let words = other.trim_start().trim_start_matches("pub(crate) ").trim_start_matches("pub(super) ");
            words.trim_start_matches("pub ").trim_start_matches("unsafe ").starts_with("fn ")
        };
        let Some(first) = (0..=at).rev().find(|&i| begins(lines[i]) && (i == at || depth(lines[i]) < depth(&line)))
        else {
            found.push((at + 1, "outside a function".to_string()));
            continue;
        };
        let end = (at..lines.len())
            .find(|&i| lines[i].trim_end() == format!("{}}}", " ".repeat(depth(lines[first]))))
            .unwrap_or(lines.len());
        let closed = lines[first..end].iter().any(|line| CLOSES.iter().any(|word| code(line).contains(word)));
        if writes || !closed {
            let name = lines[first].split("fn ").nth(1).unwrap_or("");
            found.push((at + 1, name.split(['(', '<']).next().unwrap_or("").to_string()));
        }
    }
    found
}

fn rust_files(folder: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

#[test]
fn every_written_file_is_closed_with_its_error_or_judged() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&source, &mut files);
    files.sort();
    assert!(files.len() > 50, "the sources were not found in {}", source.display());
    let (mut wrong, mut used) = (Vec::new(), Vec::new());
    for file in &files {
        let name = file.strip_prefix(&source).unwrap().to_string_lossy().replace('\\', "/");
        if name.ends_with("_tests.rs") || name == "written.rs" {
            continue;
        }
        for (line, function) in careless(&std::fs::read_to_string(file).unwrap().replace("\r\n", "\n")) {
            match HARMLESS.iter().position(|(file, known, _)| *file == name && *known == function) {
                Some(at) => used.push(at),
                None => wrong
                    .push(format!("src/{name}:{line}: `{function}` writes a file and drops the error of closing it")),
            }
        }
    }
    for (at, (file, function, _)) in HARMLESS.iter().enumerate() {
        if !used.contains(&at) {
            wrong.push(format!("src/{file}: `{function}` is listed and has no such place: take it off the list"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn the_lint_finds_each_kind_of_place() {
    let text = "
fn whole() {
    std::fs::write(path, text)?;
}

impl A {
    pub(crate) fn dropped(&self) {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(path)?;
        file.write_all(text)?;
    }

    fn closed(&self) {
        let file = create_exclusive(path)?;
        crate::written::finish(file, text, path)?;
    }

    fn flushed(&self) {
        let file = create_exclusive(path)?; // std::fs::write(
        file.sync_all()?;
    }
}

#[cfg(test)]
mod tests {
    fn a_test() {
        std::fs::write(path, text).unwrap();
    }
}
";
    assert_eq!(careless(text), [(3, "whole".to_string()), (9, "dropped".to_string())]);
}
