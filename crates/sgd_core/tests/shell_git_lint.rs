//! No text that a test hands to a shell (a hook, a filter, a helper, an editor) calls `git` by its name. The app may be
//! what runs it, and in one run on GitHub the `git` on the `PATH` is an alarm for what the app starts: such a text names the
//! test's Git by its path (`common::git_in_sh`), or defines a function `git` that does (`native_settings_meanwhile.rs`).
//!
//! What is read: every string in the `.rs` files below each crate's `tests` and `src`. One counts when `git` with a command
//! of its own stands in it where a shell looks for a program, and it looks like a script, or stands where a script is asked
//! for. In `src` only the second counts: messages for a person name commands of Git.
//!
//! (The last test here is about another list of texts, `docs/RUST-TESTS.md`: this program reads the tests' sources anyway.)
//!
//! Left alone: a line `git lfs ...`, which the app acts on itself; an alias (`alias.x=!git ...`), which only Git runs, and
//! Git finds itself; and what `ALLOWED` lists.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// (file, how the text begins, why it may stay)
const ALLOWED: [(&str, &str, &str); 1] = [(
    "sgd_core/tests/native_configured_hooks_run.rs",
    "\"$(git rev-parse --show-toplevel)/scripts/run\"",
    "the app runs no hook that comes with the clone, which this row is about; Git runs it",
)];

/// What only a script has.
const SCRIPT: [&str; 8] = ["#!/", "&&", "||", "$(", "$@", "%f", ">&2", ">/dev/null"];

/// What stands before a text that a shell gets.
const HANDED: [&str; 13] = [
    "hook(",
    "\"hook.",
    "filter.",
    ".clean",
    ".smudge",
    ".process",
    "helper",
    "ditor",
    "textconv",
    "sshCommand",
    "\"sh\"",
    "/bin/sh",
    "\"-c\"",
];

/// Whether `git` and one of its commands stand where a shell begins one.
fn calls_git(text: &str) -> bool {
    text.match_indices("git").any(|(at, _)| {
        let after = &text[at + 3..];
        let command = after.trim_start_matches([' ', '\t']);
        if command.len() == after.len() || !command.starts_with(|c: char| c.is_ascii_lowercase()) {
            return false;
        }
        if command.starts_with("lfs ") {
            return false;
        }
        let before = text[..at].trim_end_matches([' ', '\t']);
        let is_apart = before.len() < at;
        let word = before.rsplit(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("");
        before.is_empty()
            || before.ends_with([';', '&', '|', '(', '`', '{', '\n', '!'])
            || is_apart && matches!(word, "then" | "do" | "else" | "exec" | "if" | "while")
    })
}

/// The text a string in the source stands for, as far as it matters here.
fn text_of(literal: &str) -> String {
    let is_raw = literal.starts_with('r') || literal.starts_with("br");
    let inside = &literal[literal.find('"').unwrap() + 1..literal.rfind('"').unwrap()];
    if is_raw {
        return inside.to_string();
    }
    let (mut text, mut rest) = (String::new(), inside.chars().peekable());
    while let Some(c) = rest.next() {
        if c != '\\' {
            text.push(c);
            continue;
        }
        match rest.next() {
            Some('n') => text.push('\n'),
            Some('t') => text.push('\t'),
            Some('\n' | '\r') => while rest.next_if(|c| c.is_whitespace()).is_some() {},
            Some(other) => text.push(other),
            None => {}
        }
    }
    text
}

/// The length of the comment, string or character that `rest` begins with.
fn length(rest: &str) -> Option<usize> {
    if rest.starts_with("//") {
        return Some(rest.find('\n').unwrap_or(rest.len()));
    }
    if rest.starts_with("/*") {
        return Some(rest.find("*/").map_or(rest.len(), |end| end + 2));
    }
    let plain = rest.strip_prefix('b').unwrap_or(rest);
    let prefix = rest.len() - plain.len();
    if let Some(raw) = plain.strip_prefix('r') {
        let hashes = raw.bytes().take_while(|byte| *byte == b'#').count();
        if raw[hashes..].starts_with('"') {
            let begin = prefix + 1 + hashes + 1;
            let end = format!("\"{}", "#".repeat(hashes));
            return Some(rest[begin..].find(&end).map_or(rest.len(), |at| begin + at + end.len()));
        }
    }
    let quote = plain.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let mut inside = plain[1..].char_indices();
    if quote == '\'' && !plain[1..].starts_with('\\') && plain[1..].chars().nth(1) != Some('\'') {
        return Some(prefix + 1); // (a lifetime)
    }
    while let Some((at, c)) = inside.next() {
        if c == '\\' {
            inside.next();
        } else if c == quote {
            return Some(prefix + 1 + at + 1);
        }
    }
    Some(rest.len())
}

/// The strings of `source` that call `git` by its name: the line, and the text.
fn bare_calls(source: &str, is_test: bool) -> Vec<(usize, String)> {
    let mut strings = Vec::new();
    let (mut at, mut in_word) = (0, false);
    while at < source.len() {
        let rest = &source[at..];
        // (`r` and `b` begin a string only where no word goes on)
        if let Some(len) = length(rest).filter(|_| !in_word || rest.starts_with(['"', '\'', '/'])) {
            if rest.trim_start_matches(['b', 'r', '#']).starts_with('"') {
                strings.push((at, text_of(&rest[..len])));
            }
            at += len;
            in_word = false;
            continue;
        }
        let c = rest.chars().next().unwrap();
        in_word = c.is_alphanumeric() || c == '_';
        at += c.len_utf8();
    }
    if strings.iter().any(|(_, text)| text.contains("git() {")) {
        return Vec::new();
    }
    let is_handed = |at: usize| {
        let mut from = at.saturating_sub(200);
        while !source.is_char_boundary(from) {
            from += 1;
        }
        let before = source[from..at].rsplit(';').next().unwrap_or("");
        !before.trim_end().ends_with("expect(") && HANDED.iter().any(|word| before.contains(word))
    };
    strings.retain(|(at, text)| {
        let is_script = is_test && SCRIPT.iter().any(|sign| text.contains(sign));
        calls_git(text) && !text.starts_with("alias.") && (is_script || is_handed(*at))
    });
    strings.into_iter().map(|(at, text)| (source[..at].matches('\n').count() + 1, text)).collect()
}

fn rust_files(folder: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

#[test]
fn no_script_of_a_test_calls_git_by_its_name() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let (mut read, mut wrong) = (0, Vec::new());
    let mut is_met = [false; ALLOWED.len()];
    for member in std::fs::read_dir(crates).unwrap().flatten() {
        for (folder, is_test) in [("tests", true), ("src", false)] {
            let mut files = Vec::new();
            rust_files(&member.path().join(folder), &mut files);
            for file in files {
                let name = file.strip_prefix(crates).unwrap().to_str().unwrap().replace('\\', "/");
                if name.ends_with("/shell_git_lint.rs") {
                    continue;
                }
                read += 1;
                for (line, text) in bare_calls(&std::fs::read_to_string(&file).unwrap(), is_test) {
                    match ALLOWED.iter().position(|(of, begins, _)| *of == name && text.starts_with(begins)) {
                        Some(at) => is_met[at] = true,
                        None => wrong.push(format!("{name}:{line}: {text:?}")),
                    }
                }
            }
        }
    }
    println!("{read} files read");
    assert!(read > 300, "only {read} files were read");
    for ((name, begins, _), _) in ALLOWED.iter().zip(is_met).filter(|(_, is_met)| !is_met) {
        wrong.push(format!("not there any more, take it off the list: {name}: {begins}"));
    }
    assert!(wrong.is_empty(), "name the test's Git by its path (`common::git_in_sh`):\n{}", wrong.join("\n"));
}

/// `docs/RUST-TESTS.md` says which test answers each C# one: every test it names is in the file it gives.
#[test]
fn every_test_that_the_list_names_is_there() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let list = std::fs::read_to_string(crates.with_file_name("docs").join("RUST-TESTS.md")).unwrap();
    let (mut read, mut wrong, mut sources) = (0, Vec::new(), HashMap::new());
    for (at, line) in list.lines().enumerate() {
        for (file, name) in line.split('`').filter_map(|part| part.split_once(".rs::")) {
            let source = sources
                .entry(file)
                .or_insert_with(|| std::fs::read_to_string(crates.join(format!("{file}.rs"))).unwrap_or_default());
            read += 1;
            if !source.contains(&format!("fn {name}(")) {
                wrong.push(format!("line {}: {file}.rs::{name}", at + 1));
            }
        }
    }
    println!("{read} names read");
    assert!(read > 400, "only {read} names were read");
    assert!(wrong.is_empty(), "docs/RUST-TESTS.md names tests that are not there:\n{}", wrong.join("\n"));
}

/// The lint itself: what it must find and what it must leave alone.
#[test]
fn a_planted_call_is_found() {
    let found = [
        r##"hook(d, "echo hook > top.txt; git add top.txt");"##,
        r##"hook(d, "git add top.txt");"##,
        r##"let text = format!("#!/bin/sh\n[ -e done ] && exit 0\ngit config {key} '{after}'\nexit 0\n");"##,
        r##"let text = r#"#!/bin/sh
            if git diff --quiet; then exit 1; fi"#;"##,
        r##"git_ok(d, &["config", "filter.x.clean", "git hash-object --stdin"]);"##,
        r##"let text = "test -e a && \
                git  commit -m x";"##,
        r##"run(d, &["config", "hook.other.command", "git add b.txt"]);"##,
        r##"Command::new("sh").args(["-c", "exec git status"]);"##,
        r##"let text = "echo \"$(git rev-parse HEAD)\"";"##,
    ];
    for source in found {
        assert_eq!(bare_calls(source, true).len(), 1, "{source}");
    }
    let fine = [
        r##"hook(d, &format!("echo hook > top.txt; {} add top.txt", git_in_sh()));"##,
        r##"let text = "#!/bin/sh\ngit() { '{program}' \"$@\"; }\ngit config a b\n";"##,
        r##"let text = "#!/bin/sh\ngit lfs pre-push \"$@\"\n";"##,
        r##"let text = "#!/bin/sh\necho the git config is fine\n";"##,
        r##"let text = "#!/bin/sh\n/usr/bin/git config a b\n";"##,
        r##"git_ok(d, &["-c", "alias.stop=!git merge picked || true", "stop"]);"##,
        r##"panic!("git merges cleanly, the engine reports conflicts");"##,
        r##"let filter = command("a.clean").output().expect("git diff");"##,
        r##"// hook(d, "git add x")"##,
        r##"let c = '"'; let text = "git add"; let other = '"';"##,
    ];
    for source in fine {
        assert_eq!(bare_calls(source, true), [], "{source}");
    }
    assert_eq!(bare_calls(r##"let hint = "hint: git add x && git commit";"##, false), []);
    assert_eq!(bare_calls(r##"write_hook(path, "git add x");"##, false).len(), 1);
}
