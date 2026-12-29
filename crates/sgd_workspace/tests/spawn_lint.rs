//! A panic on a worker thread of GPUI's executor ends the whole app. Every background job of the app is therefore
//! wrapped in one of the guards of `threading` (`guarded`, `guarded_read`, `caught`, `caught_into`), which make an
//! error of it. This test reads the sources of `sgd_workspace` and `sgd_app` (without their tests) and finds every
//! spawn that is not a task of the UI thread and does not start with a guard.
//!
//! A place that needs none is entered below with the reason. The sources are formatted (CI checks that), so the function
//! a place is in is the nearest `fn` above it that is indented less.

use std::path::{Path, PathBuf};

/// File below `crates`, function, how many places, reason.
const NEEDS_NONE: &[(&str, &str, usize, &str)] = &[
    ("sgd_app/src/platform/file_watcher.rs", "serve", 1, THREAD),
    ("sgd_app/src/platform/shell/process_launcher.rs", "start", 1, PROGRAM),
    ("sgd_app/src/platform/shell/process_launcher.rs", "start_and_wait", 3, BOTH),
    ("sgd_app/src/platform/shell/process_launcher.rs", "reap", 1, THREAD),
    ("sgd_app/src/selfcheck/all.rs", "run", 1, PROGRAM),
    ("sgd_app/src/selfcheck/runner.rs", "run_area", 1, THREAD),
    ("sgd_app/src/selfcheck/shots/mod.rs", "start_watchdog", 1, THREAD),
    ("sgd_workspace/src/header/sync_card_reads.rs", "read", 1, SCOPED),
    ("sgd_workspace/src/selectors/selector_view_model.rs", "cancel_load", 1, THREAD),
    ("sgd_workspace/src/settings/settings_store.rs", "start_if_idle", 1, THREAD),
    ("sgd_workspace/src/shell/sync_card_view_model.rs", "cancel_read", 1, THREAD),
    ("sgd_workspace/src/threading/clock.rs", "timer", 1, THREAD),
    ("sgd_workspace/src/workflow/checkout_watch.rs", "watch", 1, THREAD),
    ("sgd_workspace/src/workflow/comparison_workflow.rs", "load_syntax_context", 1, SCOPED),
    ("sgd_workspace/src/workflow/draft_store.rs", "schedule_save", 1, THREAD),
    ("sgd_workspace/src/workflow/startup_read.rs", "first_remembered", 1, THREAD),
];

const THREAD: &str = "a thread of its own: a panic ends that thread, not the app";
const SCOPED: &str = "a scoped thread of a guarded job: its panic goes on in the job, where the guard is";
const PROGRAM: &str = "starts a program, not a job of the app";
const BOTH: &str = "starts a program, and a thread for each of its outputs";

const GUARDS: &[&str] = &["guarded(", "guarded_read(", "caught(", "caught_into("];

/// Whom a `spawn` of the UI thread is called on; their futures run where the window's own code runs.
const UI_THREAD: &[&str] = &["cx", "window"];

/// `text` without comments and with every string emptied, so that brackets can be counted.
fn bare(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '"' => {
                out.push('"');
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => {
                            if chars.next() == Some('\n') {
                                out.push('\n');
                            }
                        }
                        '"' => break,
                        '\n' => out.push('\n'),
                        _ => {}
                    }
                }
                out.push('"');
            }
            '\'' => {
                // a character ('"', '(', '\'') or a lifetime
                let mut ahead = chars.clone();
                let first = ahead.next();
                if first == Some('\\') {
                    out.push_str("' '");
                    chars.next();
                    chars.next();
                    for c in chars.by_ref() {
                        if c == '\'' {
                            break;
                        }
                    }
                } else if ahead.next() == Some('\'') {
                    out.push_str("' '");
                    chars.next();
                    chars.next();
                } else {
                    out.push('\'');
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// The text of a call's arguments: what stands between the bracket that `text` begins after and its partner.
fn arguments(text: &str) -> &str {
    let mut depth = 0;
    for (at, c) in text.char_indices() {
        match c {
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' if depth == 0 => return &text[..at],
            ')' | '}' | ']' => depth -= 1,
            _ => {}
        }
    }
    text
}

/// Whether the future given to a spawn starts with a guard. A block: its value does.
fn is_guarded(argument: &str) -> bool {
    let mut argument = argument.trim().trim_end_matches(',');
    if let Some(inside) = argument.strip_prefix('{') {
        let inside = arguments(inside);
        let mut depth = 0;
        let mut last = 0;
        for (at, c) in inside.char_indices() {
            match c {
                '(' | '{' | '[' => depth += 1,
                ')' | '}' | ']' => depth -= 1,
                ';' if depth == 0 => last = at + 1,
                _ => {}
            }
        }
        argument = inside[last..].trim();
    }
    let Some(at) = argument.find('(') else { return false };
    let called = &argument[..=at];
    let name = called.rsplit("::").next().unwrap_or(called);
    GUARDS.contains(&name)
}

/// The places of `text` that start work away from the UI thread without a guard: line and function.
fn unguarded(text: &str) -> Vec<(usize, String)> {
    let mut lines: Vec<&str> = text.lines().collect();
    let tests = |pair: &[&str]| pair[0].starts_with("#[cfg(") && pair[0].contains("test") && pair[1].contains("mod ");
    if let Some(at) = lines.windows(2).position(|pair| tests(pair) && pair[1].ends_with('{')) {
        lines.truncate(at);
    }
    let text = bare(&lines.join("\n"));
    let lines: Vec<&str> = text.lines().collect();
    let depth = |line: &str| line.len() - line.trim_start().len();
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut found = Vec::new();
    for word in ["spawn", "background_spawn", "spawn_blocking", "unblock"] {
        for (at, _) in text.match_indices(word) {
            let before = &text[..at];
            let after = &text[at + word.len()..];
            if before.ends_with(is_word) || !after.starts_with('(') || before.trim_end().ends_with("fn") {
                continue;
            }
            let receiver = before.trim_end().strip_suffix('.').map(str::trim_end);
            let on_ui = word == "spawn"
                && receiver.is_some_and(|receiver| {
                    let name = receiver.rsplit(|c| !is_word(c)).next().unwrap_or("");
                    UI_THREAD.contains(&name) || receiver.ends_with("foreground_executor()")
                });
            if on_ui || is_guarded(arguments(&after[1..])) {
                continue;
            }
            let line = before.matches('\n').count();
            let function = (0..=line)
                .rev()
                .filter(|&i| i == line || depth(lines[i]) < depth(lines[line]))
                .find_map(|i| {
                    let start = lines[i].find("fn ").filter(|&at| !lines[i][..at].ends_with(is_word))?;
                    lines[i][start + 3..].split(['(', '<']).next()
                })
                .unwrap_or("");
            found.push((line + 1, function.to_string()));
        }
    }
    found.sort();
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
fn every_background_job_is_guarded_against_a_panic_or_judged() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for name in ["sgd_workspace/src", "sgd_app/src"] {
        rust_files(&crates.join(name), &mut files);
    }
    files.sort();
    assert!(files.len() > 100, "the sources were not found in {}", crates.display());
    let (mut wrong, mut used) = (Vec::new(), vec![0; NEEDS_NONE.len()]);
    for file in &files {
        let name = file.strip_prefix(crates).unwrap().to_string_lossy().replace('\\', "/");
        if name.ends_with("tests.rs") || name.ends_with("test_support.rs") {
            continue;
        }
        for (line, function) in unguarded(&std::fs::read_to_string(file).unwrap().replace("\r\n", "\n")) {
            let known = NEEDS_NONE.iter().position(|(file, known, _, _)| *file == name && *known == function);
            match known {
                Some(at) if used[at] < NEEDS_NONE[at].2 => used[at] += 1,
                _ => wrong.push(format!("{name}:{line}: `{function}` starts a job that a panic in ends the app")),
            }
        }
    }
    for ((file, function, count, _), used) in NEEDS_NONE.iter().zip(used) {
        if used < *count {
            wrong.push(format!("{file}: `{function}` is listed with {count} places and has {used}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn the_lint_finds_each_kind_of_place() {
    let text = r#"
fn jobs(cx: &mut App) {
    cx.background_spawn(async move { token.cancel() }).detach();
    cx.background_executor()
        .spawn(async move { "guarded(" });
    std::thread::spawn(move || work());
    cx.background_spawn(crate::threading::guarded(async move { write() }));
    cx.background_executor().spawn(guarded_read(async move { read() }));
    cx.background_spawn({
        let git = git.clone(); // caught(
        crate::threading::caught(async move { git.read() })
    });
    cx.background_spawn({
        let first = crate::threading::caught(async move { one() });
        async move { two(first.await) }
    });
    cx.spawn(async move |_| {});
    window.spawn(cx, async move |_| {});
}

#[cfg(test)]
mod tests {
    fn a_test() {
        std::thread::spawn(|| ());
    }
}
"#;
    let lines: Vec<usize> = unguarded(text).into_iter().map(|(line, _)| line).collect();
    assert_eq!(lines, [3, 5, 6, 13]);
}
