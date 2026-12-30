//! No production source looks for a Git program or starts one by a path of its own: the app's Git is `Git::native`
//! (nogit lane rules, contract section 1). This reads the sources, so a new call fails here before it can ship. And every
//! place that starts any program is a row of `STARTS`: a new one, one more in a file and a row without its place fail too.
//!
//! What is read: every `.rs` file under each crate's `src`, whole, except
//! - code under `#[cfg(test)] mod name { ... }` and the files such a module declares (`#[cfg(test)] mod name;`),
//!   also with `#[cfg(all(test, ...))]` and with `#[cfg(any(test, feature = "selfcheck"))]`, the views' test modules that
//!   the headless self-checks run (fixtures built with Git, never the app's own Git);
//! - `sgd_app/src/selfcheck/`, the headless self-checks and renders (test tooling that runs on a fixture). What it starts
//!   is in `STARTS` all the same.
//!
//! Paths are matched relative to the `crates` folder, so a checkout under a folder that happens to be named `tests`
//! is still read. `a_planted_call_is_caught` shows that each form of a call is found and reported.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// Plain calls that look for or start Git: by the names that the app once had for them.
const FORBIDDEN: [&str; 8] = [
    "Git::find(",
    "Git::with_executable(",
    "Git::with_environment(",
    // Inside `impl Git`.
    "Self::find(",
    "Self::with_executable(",
    "Self::with_environment(",
    "GitProcess::new(",
    "existing_executables(",
];

/// The beginnings of the attribute of a module that is test-only, or part of the headless self-checks only.
const TEST_CFGS: [&str; 3] = ["#[cfg(test)]", "#[cfg(all(test,", "#[cfg(any(test, feature = \"selfcheck\"))]"];

/// Folders (relative to `crates`) of test tooling that runs on fixtures.
const TOOLING: [&str; 1] = ["sgd_app/src/selfcheck/"];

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
/// A `mod name;` that a test-only attribute declares, with the `#[path = "..."]` it names (relative to the folder of
/// the declaring file, as rustc reads it for an outline module).
#[derive(Debug, PartialEq, Eq)]
struct Declared {
    name: String,
    path: Option<String>,
}

fn without_test_modules(text: &str) -> (String, Vec<Declared>) {
    let chars: Vec<char> = text.chars().collect();
    let mut output: Vec<char> = chars.clone();
    let mut declared = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let line_start = index == 0 || chars[index - 1] == '\n';
        let rest: String = chars[index..chars.len().min(index + 80)].iter().collect();
        let rest = rest.trim_start();
        if !(line_start && TEST_CFGS.iter().any(|attribute| rest.starts_with(attribute))) {
            index += 1;
            continue;
        }
        // The attribute, then more attributes (a `#[path = "..."]` among them), then the item.
        let mut cursor = index;
        let mut path: Option<String> = None;
        loop {
            while cursor < chars.len() && chars[cursor].is_whitespace() {
                cursor += 1;
            }
            if chars.get(cursor) == Some(&'#') && chars.get(cursor + 1) == Some(&'[') {
                let start = cursor;
                while cursor < chars.len() && chars[cursor] != ']' {
                    cursor += 1;
                }
                cursor += 1;
                let attribute: String = chars[start..cursor.min(chars.len())].iter().collect();
                if let Some(rest) = attribute.strip_prefix("#[path") {
                    let quoted: String =
                        rest.chars().skip_while(|c| *c != '"').skip(1).take_while(|c| *c != '"').collect();
                    if !quoted.is_empty() {
                        path = Some(quoted);
                    }
                }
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
            declared.push(Declared { name, path });
            index += 1;
            continue;
        }
        // An inline module: blank it up to the matching brace.
        let end = matching_brace(&chars, cursor);
        for slot in &mut output[index..=end] {
            if *slot != '\n' {
                *slot = ' ';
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
    }
    // `Command::new(<something that names Git or an executable>)`, the argument possibly on the next lines.
    let mut from = 0;
    while let Some(at) = text[from..].find("Command::new(") {
        let position = from + at;
        let start = position + "Command::new(".len();
        from = start;
        let line_start = text[..position].rfind('\n').map_or(0, |n| n + 1);
        if text[line_start..position].trim_start().starts_with("//") {
            continue;
        }
        let mut depth = 1;
        let mut end = start;
        for (offset, c) in text[start..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                end = start + offset;
                break;
            }
        }
        let argument = text[start..end].to_ascii_lowercase();
        if argument.contains("git") || argument.contains("executable") {
            let number = text[..position].matches('\n').count() + 1;
            found.push((number, "Command::new(<git path>)".to_string()));
        }
    }
    found.sort();
    found
}

fn is_tooling(relative: &str) -> bool {
    TOOLING.iter().any(|folder| relative.starts_with(folder))
}

/// The files `#[cfg(test)] mod name;` declares in the file `relative` (and the folders of their own modules). With
/// `#[path = "x.rs"]` the file is `x.rs` in the declaring file's own folder, whatever the module's name.
fn declared_files(relative: &str, declared: &[Declared]) -> Vec<String> {
    let path = Path::new(relative);
    let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
    let folder = path.parent().unwrap().to_string_lossy().into_owned();
    let base =
        if ["lib", "main", "mod"].contains(&stem.as_str()) { folder.clone() } else { format!("{folder}/{stem}") };
    let mut files = Vec::new();
    for item in declared {
        match &item.path {
            Some(explicit) => {
                let mut parts: Vec<&str> = folder.split('/').collect();
                let explicit = explicit.replace('\\', "/");
                for part in explicit.split('/') {
                    match part {
                        "." | "" => {}
                        ".." => {
                            parts.pop();
                        }
                        other => parts.push(other),
                    }
                }
                files.push(parts.join("/"));
            }
            None => {
                files.push(format!("{base}/{}.rs", item.name));
                files.push(format!("{base}/{}/", item.name));
            }
        }
    }
    files
}

/// Every `mod name;` of `text`, with the `#[path = "..."]` on the lines before it. For a file that is itself test-only:
/// the files it declares are test-only too, without an attribute of their own.
fn file_modules(text: &str) -> Vec<Declared> {
    let mut modules = Vec::new();
    let mut path: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("#[path") {
            path = rest.split('"').nth(1).map(str::to_string);
        } else if line.starts_with("#[") {
            // another attribute of the same item
        } else {
            let item =
                line.trim_start_matches("pub(crate) ").trim_start_matches("pub(super) ").trim_start_matches("pub ");
            if let Some(name) = item.strip_prefix("mod ").and_then(|rest| rest.strip_suffix(';')) {
                modules.push(Declared { name: name.trim().to_string(), path: path.take() });
            }
            path = None;
        }
    }
    modules
}

/// Those of `files` (path relative to `crates` with `/`, and the text) that are no tests, without the test modules in them.
fn production(files: &[(String, String)]) -> Vec<(String, String)> {
    let mut test_only: HashSet<String> = HashSet::new();
    let mut stripped = Vec::new();
    for (relative, text) in files {
        let (code, declared) = without_test_modules(text);
        test_only.extend(declared_files(relative, &declared));
        stripped.push((relative.clone(), code));
    }
    // The modules of a test-only file are test-only as well, at any depth.
    let is_under = |only: &HashSet<String>, file: &str| only.iter().any(|o| file == o || file.starts_with(o.as_str()));
    let mut followed: HashSet<&str> = HashSet::new();
    loop {
        let next: Vec<&(String, String)> = files
            .iter()
            .filter(|(relative, _)| !followed.contains(relative.as_str()) && is_under(&test_only, relative))
            .collect();
        if next.is_empty() {
            break;
        }
        for (relative, text) in next {
            followed.insert(relative);
            test_only.extend(declared_files(relative, &file_modules(text)));
        }
    }
    stripped.retain(|(name, _)| !is_under(&test_only, name));
    stripped
}

/// The problems in `files`.
fn scan(files: &[(String, String)]) -> Vec<String> {
    let mut problems = Vec::new();
    for (name, code) in production(files) {
        if is_tooling(&name) {
            continue;
        }
        problems.extend(calls(&code).into_iter().map(|(number, pattern)| format!("{name}:{number}: {pattern}")));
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

    // The file of `Git` itself is no exception: it has no constructor that takes a Git program.
    let extra = "fn more() {\n    Git::with_executable(p);\n    Git::with_executable(q);\n}\n";
    let problems = scan(&[("sgd_core/src/lib.rs".to_string(), extra.to_string())]);
    let expected = ["sgd_core/src/lib.rs:2: Git::with_executable(", "sgd_core/src/lib.rs:3: Git::with_executable("];
    assert_eq!(problems, expected);
}

#[test]
fn a_path_attribute_names_the_exempt_file_relative_to_the_declaring_folder() {
    let call = "fn x() {\n    Git::find();\n}\n";
    let declaring = "#[cfg(test)]\n#[path = \"native_patch_parity_tests.rs\"]\nmod parity_tests;\n";
    // Positive: the file `#[path]` names is exempt, in the declaring file's folder.
    let files = vec![
        ("sgd_core/src/native_patch.rs".to_string(), declaring.to_string()),
        ("sgd_core/src/native_patch_parity_tests.rs".to_string(), call.to_string()),
    ];
    assert_eq!(scan(&files), Vec::<String>::new());
    // Negative: the file the module's name alone would suggest is not exempt when `#[path]` points elsewhere, and a
    // file of that name elsewhere is read.
    let files = vec![
        ("sgd_core/src/native_patch.rs".to_string(), declaring.to_string()),
        ("sgd_core/src/native_patch/parity_tests.rs".to_string(), call.to_string()),
        ("sgd_core/src/other/native_patch_parity_tests.rs".to_string(), call.to_string()),
    ];
    assert_eq!(
        scan(&files),
        [
            "sgd_core/src/native_patch/parity_tests.rs:2: Git::find(",
            "sgd_core/src/other/native_patch_parity_tests.rs:2: Git::find("
        ]
    );
    // `..` climbs out of the folder, as rustc reads it.
    let up = "#[cfg(test)]\n#[path = \"../shared/tests.rs\"]\nmod shared;\n";
    let files = vec![
        ("sgd_core/src/a/b.rs".to_string(), up.to_string()),
        ("sgd_core/src/shared/tests.rs".to_string(), call.to_string()),
    ];
    assert_eq!(scan(&files), Vec::<String>::new());
}

#[test]
fn the_modules_of_a_test_file_are_exempt_and_those_of_a_production_file_are_not() {
    let call = "fn x() {\n    Git::find();\n}\n";
    let nested = "use super::*;\n#[path = \"recheck_tests.rs\"]\nmod recheck;\n";
    let files = |attribute: &str| {
        vec![
            ("sgd_core/src/patch.rs".to_string(), format!("{attribute}#[path = \"tests_a.rs\"]\nmod tests_a;\n")),
            ("sgd_core/src/tests_a.rs".to_string(), nested.to_string()),
            ("sgd_core/src/recheck_tests.rs".to_string(), call.to_string()),
            ("sgd_core/src/other.rs".to_string(), call.to_string()),
        ]
    };
    assert_eq!(scan(&files("#[cfg(test)]\n")), ["sgd_core/src/other.rs:2: Git::find("]);
    // The same tree without `#[cfg(test)]` at its top is production code, all of it.
    assert_eq!(
        scan(&files("")),
        ["sgd_core/src/recheck_tests.rs:2: Git::find(", "sgd_core/src/other.rs:2: Git::find("]
    );
}

#[test]
fn self_calls_and_a_command_across_lines_are_caught() {
    for (code, what) in [
        ("let _ = Self::find();", "Self::find"),
        ("let _ = Self::with_executable(p);", "Self::with_executable"),
        ("let _ = Self::with_environment(p, []);", "Self::with_environment"),
        ("let _ = std::process::Command::new(\n        git_path,\n    );", "a command across lines"),
        ("let _ = Command::new(\n        common::git_executable(),\n    );", "a command with a call across lines"),
    ] {
        let source = format!("fn production() {{\n    {code}\n}}\n");
        let problems = scan(&[("sgd_workspace/src/planted.rs".to_string(), source)]);
        assert_eq!(problems.len(), 1, "{what}: {problems:?}");
        assert!(problems[0].starts_with("sgd_workspace/src/planted.rs:2:"), "{what}: {problems:?}");
    }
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

/// Every place outside the tests that starts a program: the file, how many, what it starts and why. For people,
/// docs/ARCHITECTURE.md says it under "What the app starts": a new row belongs there too.
const STARTS: &[(&str, usize, &str)] = &[
    (
        "sgd_app/src/platform/shell/process_launcher.rs",
        2,
        "the file manager, a terminal, the editor or the browser: the person asked for it",
    ),
    ("sgd_app/src/selfcheck/all.rs", 1, "the app itself, for one area of `--selfcheck --area all`"),
    (
        "sgd_core/src/native_write/hooks.rs",
        5,
        "a hook of the repository or the settings, through `sh` (2) or by itself (2); `taskkill` on Windows, to end one",
    ),
    (
        "sgd_core/src/native_write/signing.rs",
        2,
        "the program that signs a commit or names the key; on Windows a script goes through `sh`",
    ),
    ("sgd_core/src/network_ssh_choice.rs", 1, "`sh`, for an SSH command of the settings that is a command line"),
    ("sgd_core/src/network_ssh_program.rs", 1, "the SSH program that the person's settings name or need"),
    ("sgd_core/src/network_stage.rs", 1, "for tests only (`in_own_process`): the test program itself"),
    ("sgd_core/src/speed_up.rs", 1, "`/sbin/mount` on a Mac, to see whether a folder is on a network drive"),
    ("sgd_core/src/ssh_askpass/proof.rs", 1, "the app itself, to see that it answers as the program that asks"),
    ("sgd_workspace/src/settings/diagnostics_report.rs", 1, "`ver`, `sw_vers` or `uname`, for Copy diagnostics"),
];

/// The lines of `text` that make a `Command`, called or handed on (`map(Command::new)`), or give it another name, under
/// which this would not find it. Comment lines are skipped.
fn starts(text: &str) -> Vec<usize> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut found = Vec::new();
    for (number, line) in text.lines().enumerate().filter(|(_, line)| !line.trim_start().starts_with("//")) {
        for (at, _) in line.match_indices("Command") {
            let after = &line[at + "Command".len()..];
            let makes = after.strip_prefix("::new").is_some_and(|rest| !rest.starts_with(is_word));
            let renames = after.strip_prefix(" as ").is_some_and(|name| !name.starts_with("_"));
            if !line[..at].ends_with(is_word) && (makes || renames) {
                found.push(number + 1);
            }
        }
    }
    found
}

/// Where `files` and the `judged` rows differ.
fn unjudged(files: &[(String, String)], judged: &[(&str, usize, &str)]) -> Vec<String> {
    let mut places: BTreeMap<String, (Vec<usize>, usize)> = BTreeMap::new();
    for (name, code) in production(files) {
        let lines = starts(&code);
        if !lines.is_empty() {
            places.entry(name).or_default().0 = lines;
        }
    }
    for (name, count, _) in judged {
        places.entry(name.to_string()).or_default().1 += count;
    }
    let differ = places.into_iter().filter(|(_, (lines, count))| lines.len() != *count);
    differ
        .map(|(name, (lines, count))| format!("{name}: programs start at the lines {lines:?}, and {count} are judged"))
        .collect()
}

#[test]
fn every_place_that_starts_a_program_is_judged() {
    let files = read_all();
    assert!(files.len() > 100, "found only {} sources", files.len());
    let problems = unjudged(&files, STARTS);
    assert!(
        problems.is_empty(),
        "what is started, and why? Write it into STARTS and into \"What the app starts\" (docs/ARCHITECTURE.md):\n{}",
        problems.join("\n")
    );
}

#[test]
fn a_start_without_a_row_one_more_and_a_row_without_a_start_are_caught() {
    let file = |name: &str, starts: usize| {
        (format!("sgd_core/src/{name}.rs"), format!("fn x() {{\n{}}}\n", "    Command::new(\"a\");\n".repeat(starts)))
    };
    let judged: &[(&str, usize, &str)] = &[("sgd_core/src/a.rs", 1, "why"), ("sgd_core/src/b.rs", 2, "why")];
    assert_eq!(unjudged(&[file("a", 1), file("b", 2), file("c", 0)], judged), Vec::<String>::new());
    // a new place in a file without a row
    assert_eq!(
        unjudged(&[file("a", 1), file("b", 2), file("c", 1)], judged),
        ["sgd_core/src/c.rs: programs start at the lines [2], and 0 are judged"]
    );
    // one more in a file with a row
    assert_eq!(
        unjudged(&[file("a", 2), file("b", 2)], judged),
        ["sgd_core/src/a.rs: programs start at the lines [2, 3], and 1 are judged"]
    );
    // a row that nothing fits any more: one place is gone, or the file is
    assert_eq!(
        unjudged(&[file("a", 1), file("b", 1)], judged),
        ["sgd_core/src/b.rs: programs start at the lines [2], and 2 are judged"]
    );
    assert_eq!(
        unjudged(&[file("a", 1)], judged),
        ["sgd_core/src/b.rs: programs start at the lines [], and 2 are judged"]
    );
}

#[test]
fn each_way_to_write_a_start_is_found_and_the_tests_are_left_out() {
    for line in [
        "Command::new(program)",
        "std::process::Command::new(\"a\").spawn()",
        "let c = Command::new(",
        "names.map(Command::new)",
        "use std::process::Command as Program;",
        "use std::process::{Child, Command as Program};",
    ] {
        assert_eq!(starts(line), [1], "{line}");
    }
    for line in [
        "// Command::new(program)",
        "AppCommand::new(&id)",
        "Command::newer()",
        "use crate::views::command::{self, BindCommand as _};",
        "use std::process::{Command, Stdio};",
        "fn run(command: &mut Command)",
    ] {
        assert_eq!(starts(line), [0usize; 0], "{line}");
    }
    let source = |attribute: &str| {
        let text = format!("fn a() {{}}\n{attribute}\nmod tests {{\n    fn t() {{ Command::new(\"a\"); }}\n}}\n");
        vec![("sgd_core/src/a.rs".to_string(), text)]
    };
    for attribute in ["#[cfg(test)]", "#[cfg(all(test, windows))]", "#[cfg(all(test, target_os = \"linux\"))]"] {
        assert_eq!(unjudged(&source(attribute), &[]), Vec::<String>::new(), "{attribute}");
    }
    for attribute in ["#[cfg(windows)]", "#[cfg(not(test))]", "#[cfg(any(test, windows))]"] {
        assert_eq!(unjudged(&source(attribute), &[]).len(), 1, "{attribute}");
    }
}

/// The test files that may start a Git by its path: the helpers that give it the tests' own configuration, the
/// transport harness (which sets that configuration for its whole process) and this file, whose text holds the forms.
const MAY_START_GIT: [&str; 3] = ["common/mod.rs", "native_transport/harness.rs", "no_git_lookup.rs"];

/// The lines of a test source that start the tests' Git, or `git` by name, without `common::command()`. Such a Git reads
/// the machine's system configuration: its credential helper may wait for a person (the macOS keychain, which held a
/// run on a Mac runner until the job's time was over).
fn bare_git(text: &str) -> Vec<usize> {
    let mut found = Vec::new();
    for (position, _) in text.match_indices("Command::new(") {
        let line_start = text[..position].rfind('\n').map_or(0, |n| n + 1);
        if text[line_start..position].trim_start().starts_with("//") {
            continue;
        }
        // the argument, up to the bracket that closes the call
        let mut depth = 1;
        let argument: String = text[position + "Command::new(".len()..]
            .chars()
            .take_while(|c| {
                depth += match c {
                    '(' => 1,
                    ')' => -1,
                    _ => 0,
                };
                depth > 0
            })
            .collect();
        if argument.contains("git_executable") || argument.contains("\"git\"") {
            found.push(text[..position].matches('\n').count() + 1);
        }
    }
    found
}

#[test]
fn tests_start_git_only_with_the_tests_own_configuration() {
    // (the workspace tests set it for their whole process, so theirs are not looked at)
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut paths = Vec::new();
    sources(&tests, &mut paths);
    assert!(paths.len() > 150, "found only {} test sources", paths.len());
    let mut problems = Vec::new();
    for path in paths {
        let relative = path.strip_prefix(&tests).unwrap().to_string_lossy().replace('\\', "/");
        if !MAY_START_GIT.contains(&relative.as_str()) {
            let text = std::fs::read_to_string(&path).unwrap();
            problems.extend(bare_git(&text).into_iter().map(|line| format!("{relative}:{line}")));
        }
    }
    assert!(problems.is_empty(), "use common::command() instead:\n{}", problems.join("\n"));
}

#[test]
fn a_bare_git_in_a_test_is_caught() {
    assert_eq!(bare_git("let mut git = Command::new(common::git_executable());"), [1]);
    assert_eq!(bare_git("\nlet c = std::process::Command::new(\n    super::common::git_executable(),\n);"), [2]);
    assert_eq!(bare_git("Command::new(std::env::var(\"X\").unwrap_or_else(|_| \"git\".into()))"), [1]);
    assert_eq!(bare_git("// Command::new(git_executable())\ncommon::command(); Command::new(\"cmd\")"), [0usize; 0]);
}
