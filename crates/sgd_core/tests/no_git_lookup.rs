//! No production source looks for a Git program or starts one by a path of its own: the app's Git is `Git::native`
//! (nogit lane rules, contract section 1). This reads the sources, so a new call fails here before it can ship.
//!
//! What is read: every `.rs` file under each crate's `src`, whole, except
//! - code under `#[cfg(test)] mod name { ... }` and the files such a module declares (`#[cfg(test)] mod name;`),
//!   also with `#[cfg(any(test, feature = "selfcheck"))]`, the views' test modules that the headless self-checks
//!   run (fixtures built with Git, never the app's own Git);
//! - `sgd_app/src/selfcheck/`, the headless self-checks and renders (test tooling that runs on a fixture);
//! - the few calls that ARE the constructors and the choke point, listed with their number in `ALLOWED_CALLS`: one
//!   more than listed in those files fails.
//!
//! Paths are matched relative to the `crates` folder, so a checkout under a folder that happens to be named `tests`
//! is still read. `a_planted_call_is_caught` shows that each form of a call is found and reported.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Plain calls that look for or start Git, or build a command Git.
const FORBIDDEN: [&str; 5] =
    ["Git::find(", "Git::with_executable(", "Git::with_environment(", "GitProcess::new(", "existing_executables("];

/// The attribute of a module that is test-only, or part of the headless self-checks only.
const SELFCHECK_CFG: &str = "#[cfg(any(test, feature = \"selfcheck\"))]";

/// Folders (relative to `crates`) of test tooling that runs on fixtures.
const TOOLING: [&str; 1] = ["sgd_app/src/selfcheck/"];

/// (file relative to `crates`, pattern, how many lines may have it): the constructors and the choke point.
const ALLOWED_CALLS: [(&str, &str, usize); 6] = [
    // `Git::find` and the constructors of a command Git.
    ("sgd_core/src/lib.rs", "existing_executables(", 1),
    ("sgd_core/src/lib.rs", "Git::with_executable(", 1),
    ("sgd_core/src/lib.rs", "Git::with_environment(", 1),
    ("sgd_core/src/lib.rs", "GitProcess::new(", 2),
    // The definition, and the one place a Git program starts (`GitProcess::start`).
    ("sgd_core/src/process.rs", "existing_executables(", 1),
    ("sgd_core/src/process.rs", "Command::new(<git path>)", 1),
];

fn sources(directory: &Path, into: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, into);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            into.push(path);
        }
    }
}

/// The text with every `#[cfg(test)] mod name { ... }` block blanked (line breaks kept, so line numbers hold), and
/// the names of the files that `#[cfg(test)] mod name;` declares. Braces inside strings, characters and comments do
/// not count.
fn without_test_modules(text: &str) -> (String, Vec<String>) {
    let chars: Vec<char> = text.chars().collect();
    let mut output: Vec<char> = chars.clone();
    let mut declared = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let line_start = index == 0 || chars[index - 1] == '\n';
        let rest: String = chars[index..chars.len().min(index + 80)].iter().collect();
        let rest = rest.trim_start();
        if !(line_start && (rest.starts_with("#[cfg(test)]") || rest.starts_with(SELFCHECK_CFG))) {
            index += 1;
            continue;
        }
        // The attribute, then more attributes, then the item.
        let mut cursor = index;
        loop {
            while cursor < chars.len() && chars[cursor].is_whitespace() {
                cursor += 1;
            }
            if chars.get(cursor) == Some(&'#') && chars.get(cursor + 1) == Some(&'[') {
                while cursor < chars.len() && chars[cursor] != ']' {
                    cursor += 1;
                }
                cursor += 1;
            } else {
                break;
            }
        }
        let item: String = chars[cursor.min(chars.len())..chars.len().min(cursor + 80)].iter().collect();
        let item = item.trim_start_matches("pub(crate) ").trim_start_matches("pub ");
        let Some(after_mod) = item.strip_prefix("mod ") else {
            // Another test-only item (a function, an import): left in the scan, which is stricter.
            index += 1;
            continue;
        };
        let name: String = after_mod.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        if after_mod[name.len()..].trim_start().starts_with(';') {
            declared.push(name);
            index += 1;
            continue;
        }
        // An inline module: blank it up to the matching brace.
        let end = matching_brace(&chars, cursor);
        for blank in index..=end {
            if output[blank] != '\n' {
                output[blank] = ' ';
            }
        }
        index = end + 1;
    }
    (output.into_iter().collect(), declared)
}

/// The position of the `}` that closes the first `{` at or after `from`.
fn matching_brace(chars: &[char], from: usize) -> usize {
    let (mut depth, mut started, mut position) = (0i32, false, from);
    while position < chars.len() {
        match chars[position] {
            '/' if chars.get(position + 1) == Some(&'/') => {
                while position < chars.len() && chars[position] != '\n' {
                    position += 1;
                }
                continue;
            }
            '/' if chars.get(position + 1) == Some(&'*') => {
                position += 2;
                while position + 1 < chars.len() && !(chars[position] == '*' && chars[position + 1] == '/') {
                    position += 1;
                }
                position += 2;
                continue;
            }
            'r' if matches!(chars.get(position + 1), Some('"' | '#'))
                && (position == 0 || !(chars[position - 1].is_alphanumeric() || chars[position - 1] == '_')) =>
            {
                let mut hashes = 0;
                let mut probe = position + 1;
                while chars.get(probe) == Some(&'#') {
                    hashes += 1;
                    probe += 1;
                }
                if chars.get(probe) == Some(&'"') {
                    position = probe + 1;
                    while position < chars.len() {
                        if chars[position] == '"' && (0..hashes).all(|h| chars.get(position + 1 + h) == Some(&'#')) {
                            position += hashes;
                            break;
                        }
                        position += 1;
                    }
                }
            }
            '"' => {
                position += 1;
                while position < chars.len() && chars[position] != '"' {
                    if chars[position] == '\\' {
                        position += 1;
                    }
                    position += 1;
                }
            }
            '\'' => {
                // A character literal ('x', '\n', '{'), not a lifetime ('a).
                if chars.get(position + 1) == Some(&'\\') || chars.get(position + 2) == Some(&'\'') {
                    position += 1;
                    while position < chars.len() && chars[position] != '\'' {
                        if chars[position] == '\\' {
                            position += 1;
                        }
                        position += 1;
                    }
                }
            }
            '{' => {
                depth += 1;
                started = true;
            }
            '}' => {
                depth -= 1;
                if started && depth == 0 {
                    return position;
                }
            }
            _ => {}
        }
        position += 1;
    }
    chars.len().saturating_sub(1)
}

/// Aliases of `Git` imported in `text` (`use sgd_core::Git as G;`).
fn aliases(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for line in text.lines() {
        if let Some(position) = line.find("Git as ") {
            let name: String =
                line[position + "Git as ".len()..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if !name.is_empty() && name != "_" {
                found.push(name);
            }
        }
    }
    found
}

/// The patterns found on the code lines of `text`, with their line numbers. Comment lines are skipped.
fn calls(text: &str) -> Vec<(usize, String)> {
    let aliases = aliases(text);
    let mut found = Vec::new();
    for (number, line) in text.lines().enumerate() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        for pattern in FORBIDDEN {
            if line.contains(pattern) {
                found.push((number + 1, pattern.to_string()));
            }
        }
        for alias in &aliases {
            for constructor in ["find", "with_executable", "with_environment"] {
                if line.contains(&format!("{alias}::{constructor}")) {
                    found.push((number + 1, format!("{alias}::{constructor} (an alias of Git)")));
                }
            }
        }
        // `Git::find` used as a value (`.map(Git::find)`, `let f = Git::find;`), or as `<Git>::find`.
        let mut from = 0;
        while let Some(at) = line[from..].find("Git::find") {
            let end = from + at + "Git::find".len();
            if !line[end..].starts_with('(') {
                found.push((number + 1, "Git::find as a value".to_string()));
            }
            from = end;
        }
        if line.contains("Git>::find") || line.contains("Git>::with_") {
            found.push((number + 1, "<Git>::find".to_string()));
        }
        // `Command::new(<something that names Git or an executable>)`.
        let mut from = 0;
        while let Some(at) = line[from..].find("Command::new(") {
            let start = from + at + "Command::new(".len();
            let argument = line[start..].split(')').next().unwrap_or("").to_ascii_lowercase();
            if argument.contains("git") || argument.contains("executable") {
                found.push((number + 1, "Command::new(<git path>)".to_string()));
            }
            from = start;
        }
    }
    found
}

fn is_tooling(relative: &str) -> bool {
    TOOLING.iter().any(|folder| relative.starts_with(folder))
}

/// The files `#[cfg(test)] mod name;` declares in the file `relative` (and the folders of their own modules).
fn declared_files(relative: &str, names: &[String]) -> Vec<String> {
    let path = Path::new(relative);
    let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
    let folder = path.parent().unwrap().to_string_lossy().into_owned();
    let base = if ["lib", "main", "mod"].contains(&stem.as_str()) { folder } else { format!("{folder}/{stem}") };
    names.iter().flat_map(|name| [format!("{base}/{name}.rs"), format!("{base}/{name}/")]).collect()
}

/// The problems in `files` (path relative to `crates` with `/`, and the text).
fn scan(files: &[(String, String)]) -> Vec<String> {
    let mut test_only: HashSet<String> = HashSet::new();
    let mut stripped = Vec::new();
    for (relative, text) in files {
        let (code, declared) = without_test_modules(text);
        test_only.extend(declared_files(relative, &declared));
        stripped.push((relative.clone(), code));
    }
    let under_test_only = |file: &str| test_only.iter().any(|only| file == only || file.starts_with(only.as_str()));
    let mut problems = Vec::new();
    for (name, code) in stripped {
        if is_tooling(&name) || under_test_only(&name) {
            continue;
        }
        let found = calls(&code);
        for &(_, pattern, allowed) in ALLOWED_CALLS.iter().filter(|(path, _, _)| *path == name) {
            let count = found.iter().filter(|(_, seen)| seen == pattern).count();
            if count > allowed {
                problems.push(format!("{name}: {count} lines with {pattern}, {allowed} allowed"));
            }
        }
        for (number, pattern) in found {
            if !ALLOWED_CALLS.iter().any(|(path, listed, _)| *path == name && *listed == pattern) {
                problems.push(format!("{name}:{number}: {pattern}"));
            }
        }
    }
    problems
}

fn read_all() -> Vec<(String, String)> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(&crates).unwrap().flatten() {
        sources(&entry.path().join("src"), &mut paths);
    }
    paths
        .into_iter()
        .map(|path| {
            let relative = path.strip_prefix(&crates).unwrap().to_string_lossy().replace('\\', "/");
            (relative, std::fs::read_to_string(&path).unwrap())
        })
        .collect()
}

#[test]
fn production_sources_never_look_for_or_start_a_git_program() {
    let files = read_all();
    assert!(files.len() > 100, "found only {} sources", files.len());
    let problems = scan(&files);
    assert!(problems.is_empty(), "production code looks for or starts a Git program:\n{}", problems.join("\n"));
}

#[test]
fn a_planted_call_is_caught() {
    // Each form, planted in a production file, is reported with its place.
    let forms = [
        ("let _ = Git::find();", "a plain call"),
        ("let _ = sgd_core::Git::with_executable(p);", "a qualified call"),
        ("let f = Git::find;", "a function value"),
        ("let _ = <Git>::find();", "the qualified-path form"),
        ("let _ = GitProcess::new(path, vec![]);", "a process"),
        ("let _ = existing_executables();", "the discovery"),
        ("let _ = std::process::Command::new(git_path);", "a command with a Git path"),
        ("let _ = std::process::Command::new(\"git\");", "a command named git"),
    ];
    for (code, what) in forms {
        let file = ("sgd_workspace/src/planted.rs".to_string(), format!("pub fn production() {{\n    {code}\n}}\n"));
        let problems = scan(&[file]);
        assert_eq!(problems.len(), 1, "{what} was not caught exactly once: {code} -> {problems:?}");
        assert!(problems[0].starts_with("sgd_workspace/src/planted.rs:2:"), "{problems:?}");
    }
    let alias =
        ("sgd_app/src/planted.rs".to_string(), "use sgd_core::Git as G;\nfn x() {\n    G::find();\n}\n".to_string());
    assert_eq!(scan(&[alias]).len(), 1);

    // A call after a test module is read; one inside it is not; braces in strings and characters do not end the module
    // early.
    let source = "fn a() {}\n#[cfg(test)]\nmod tests {\n    fn t() { let _ = \"}\"; Git::find(); }\n    fn u() { let c = '}'; }\n}\nfn b() {\n    Git::find();\n}\n";
    let problems = scan(&[("sgd_workspace/src/planted.rs".to_string(), source.to_string())]);
    assert_eq!(problems, ["sgd_workspace/src/planted.rs:8: Git::find("]);

    // Everything after the first `#[cfg(test)]` is no longer exempt: a test-only function is not a module.
    let source = "#[cfg(test)]\nfn only_in_tests() {}\nfn production() {\n    Git::find();\n}\n";
    assert_eq!(scan(&[("sgd_workspace/src/planted.rs".to_string(), source.to_string())]).len(), 1);

    // The constructors' file is read as a whole: one call more than listed fails.
    let extra = "fn more() {\n    Git::with_executable(p);\n    Git::with_executable(q);\n}\n";
    let problems = scan(&[("sgd_core/src/lib.rs".to_string(), extra.to_string())]);
    assert!(problems.iter().any(|p| p.contains("2 lines with Git::with_executable(")), "{problems:?}");
}

#[test]
fn files_of_test_modules_and_the_selfcheck_folder_are_exempt_and_nothing_else() {
    let call = "fn x() {\n    Git::find();\n}\n";
    let files = vec![
        ("sgd_workspace/src/lib.rs".to_string(), "#[cfg(test)]\nmod native_tests;\npub mod real;\n".to_string()),
        ("sgd_workspace/src/native_tests.rs".to_string(), call.to_string()),
        ("sgd_workspace/src/real.rs".to_string(), call.to_string()),
        ("sgd_app/src/selfcheck/shots/mod.rs".to_string(), call.to_string()),
    ];
    assert_eq!(scan(&files), ["sgd_workspace/src/real.rs:2: Git::find("]);
    // A folder named like the exempt ones, above the crates, changes nothing: only the relative path counts.
    let relative = Path::new("/work/tests/selfcheck/examples/simple/crates/sgd_core/src/native.rs")
        .strip_prefix("/work/tests/selfcheck/examples/simple/crates")
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    assert!(!is_tooling(&relative));
    assert_eq!(scan(&[(relative, call.to_string())]).len(), 1);
}
