//! `src/object_id.rs` is the only product code that knows how long an object id is and the only one that calls git2's
//! functions that take SHA-1 when nobody says otherwise. This test reads the sources and names every other place.
//!
//! A line that has such a number for another reason has that reason on the line above it: `// id-lint: an LFS digest`. A byte that names the hash in a
//! file (`header[5] != 1`) has no pattern of its own; the tests with a SHA-256 multi-pack index find those.

use std::path::{Path, PathBuf};

/// Files whose places are not moved behind `Format` yet. A file without any is taken off the list, or the test fails.
const NOT_MOVED_YET: &[&str] = &[];

/// Calls that pick SHA-1 silently or name a format of git2's, and what to use.
const CALLS: &[(&str, &str)] = &[
    ("Oid::from_str", "Format::parse"),
    ("parse::<Oid>", "Format::parse"),
    ("Oid::from_bytes", "Format::id_of"),
    ("Oid::hash_object", "Format::hash"),
    ("Oid::hash_file", "Format::hash_file"),
    ("ZERO_SHA", "Format::zero, or object_id::zero_beside an id"),
    ("Index::new", "Format::new_index"),
    ("Index::open", "Format::open_index"),
    ("Odb::open_ext", "Format::open_objects"),
    ("ObjectFormat", "object_id::Format"),
    ("[u8; 20]", "Format::raw_len, or object_id's types for a stored id"),
    ("[0u8; 20]", "Format::raw_len, or object_id's types for a stored id"),
    ("[u8; 32]", "Format::raw_len, or object_id's types for a stored id"),
    ("[0u8; 32]", "Format::raw_len, or object_id's types for a stored id"),
    ("\"0\".repeat(", "Format::zero_hex"),
];

/// Lengths of an id: raw, in digits, a loose object's file name, two ids of a reflog line.
const LENGTHS: &[&str] = &["20", "32", "38", "40", "41", "62", "64", "65", "81", "82", "129", "130"];

#[test]
fn only_object_id_rs_knows_the_lengths_of_an_id() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&source, &mut files);
    assert!(files.len() > 50, "the sources were not found in {}", source.display());
    let mut wrong = Vec::new();
    let mut waiting: Vec<&str> = NOT_MOVED_YET.to_vec();
    for file in &files {
        let name = file.strip_prefix(&source).unwrap().to_string_lossy().replace('\\', "/");
        if name == "object_id.rs" || name.ends_with("_tests.rs") {
            continue;
        }
        let found = findings(&std::fs::read_to_string(file).unwrap());
        if NOT_MOVED_YET.contains(&name.as_str()) {
            if !found.is_empty() {
                waiting.retain(|listed| *listed != name);
            }
            continue;
        }
        wrong.extend(found.into_iter().map(|(line, what)| format!("src/{name}:{line}: {what}")));
    }
    assert!(wrong.is_empty(), "the length of an object id outside object_id.rs:\n{}", wrong.join("\n"));
    assert!(waiting.is_empty(), "nothing left to move in these files, take them off the list: {waiting:?}");
}

/// libgit2's search paths are one set for the process: only `config_context.rs` sets them, and only the alignment with a
/// command Git and its own test ask it to. (`ConfigContext::activate`, the engine's own way there, stops a unit test itself;
/// a program below `tests` has a process of its own.)
#[test]
fn only_config_context_sets_the_search_paths_of_libgit2() {
    const ASKING: &[&str] = &["sgd_core/src/native.rs", "sgd_core/src/native_mode_tests.rs"];
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(crates).unwrap() {
        let source = entry.unwrap().path().join("src");
        if source.is_dir() {
            rust_files(&source, &mut files);
        }
    }
    assert!(files.len() > 100, "the sources were not found in {}", crates.display());
    let mut wrong = Vec::new();
    let mut setting = 0;
    for file in &files {
        let name = file.strip_prefix(crates).unwrap().to_string_lossy().replace('\\', "/");
        for (index, line) in std::fs::read_to_string(file).unwrap().lines().enumerate() {
            let code = line.split("//").next().unwrap();
            if !code.contains("set_search_path") {
                continue;
            }
            setting += 1;
            let asks = code.contains("config_context::set_search_paths(") && ASKING.contains(&name.as_str());
            if name != "sgd_core/src/config_context.rs" && !asks {
                wrong.push(format!("{name}:{}: {}", index + 1, line.trim()));
            }
        }
    }
    assert!(setting >= 4, "the calls were not found");
    assert!(wrong.is_empty(), "libgit2's search paths are set outside config_context.rs:\n{}", wrong.join("\n"));
}

fn rust_files(folder: &Path, files: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

/// The places of one file, with their line numbers: not in comments, test modules or lines with a reason.
fn findings(text: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut test_only = false; // the line before was `#[cfg(test)]`
    let mut in_test_module = false;
    let mut excused = false; // the line before gives a reason
    for (index, line) in text.lines().enumerate() {
        if in_test_module {
            in_test_module = line != "}";
            continue;
        }
        if test_only && line.contains("mod ") && line.ends_with('{') {
            (in_test_module, test_only) = (true, false);
            continue;
        }
        test_only = line == "#[cfg(test)]" || (test_only && line.starts_with("#["));
        if std::mem::replace(&mut excused, line.trim_start().starts_with("// id-lint: ")) {
            continue;
        }
        let code = if line.trim_start().starts_with("//") { "" } else { line.split(" // ").next().unwrap_or("") };
        for (call, instead) in CALLS {
            if code.contains(call) {
                found.push((index + 1, format!("{call}: use {instead}")));
            }
        }
        if let Some(what) = length_of_an_id(code).or_else(|| literal_id(code)) {
            found.push((index + 1, format!("{what}: ask the repository's Format")));
        }
    }
    found
}

/// `len()` compared with a length of an id, or a slice or an index at one.
fn length_of_an_id(code: &str) -> Option<String> {
    let number_at = |rest: &str| {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let next = rest[digits.len()..].chars().next();
        (LENGTHS.contains(&digits.as_str()) && !next.is_some_and(|c| c.is_alphanumeric() || c == '_')).then_some(digits)
    };
    for (at, _) in code.match_indices("len()") {
        let rest = code[at + 5..].trim_start();
        let compared = ["==", "!=", ">=", "<=", ">", "<"].iter().find_map(|sign| rest.strip_prefix(sign));
        if let Some(number) = compared.map(str::trim_start).filter(|rest| !shifted(rest)).and_then(number_at) {
            return Some(format!("a length compared with {number}"));
        }
    }
    for (at, _) in code.match_indices(['[', '(']) {
        let inside = &code[at + 1..];
        let end = inside.find([']', ')']).unwrap_or(inside.len());
        let inside = &inside[..end];
        let is_index = code.as_bytes()[at] == b'['
            && at > 0
            && matches!(code.as_bytes()[at - 1], b')' | b']' | b'_' | b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9');
        if let Some((from, to)) = inside.split_once("..") {
            // the bounds of a slice; a pattern or a loop over numbers has no bracket straight around it
            let before = code[..at].trim_end_matches('(');
            if (is_index || before.ends_with(".get"))
                && let Some(number) = number_at(from).or_else(|| number_at(to.trim_start_matches('=')))
            {
                return Some(format!("a slice at {number}"));
            }
        } else if is_index && number_at(inside).is_some_and(|number| number == inside) {
            return Some(format!("an index at {inside}"));
        }
    }
    None
}

/// `1 << 20` and `64 * 1024` are sizes, not lengths of an id.
fn shifted(rest: &str) -> bool {
    let after = rest.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start();
    after.starts_with("<<") || after.starts_with('*')
}

/// A string that is a whole id.
fn literal_id(code: &str) -> Option<String> {
    code.split('"')
        .find(|text| matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(|text| format!("the id \"{text}\""))
}

/// The lint itself: what it must find and what it must leave alone.
#[test]
fn the_lint_finds_each_kind_of_place() {
    for bad in [
        "let id = git2::Oid::from_str(text)?;",
        "let id: Oid = Oid::from_str_ext(text, format)?;",
        "let id = text.parse::<Oid>()?;",
        "let index = Index::open(&path)?;",
        "old: Oid::ZERO_SHA1,",
        "id: [u8; 20],",
        "let zeros = \"0\".repeat(40);",
        "if id.len() != 40 {",
        "if name.len()==38 {",
        "let (old, new) = (head.get(..40), head.get(41..81));",
        "if line.as_bytes()[40] == b' ' {",
        "kept.push_str(&line[40..]);",
        "let empty = \"4b825dc642cb6eb9a060e54bf8d69288fbee4904\";",
    ] {
        assert_eq!(findings(bad).len(), 1, "{bad}");
    }
    for good in [
        "// Oid::from_str takes a short text",
        "let id = format.parse(text)?; // not Oid::from_str",
        "// id-lint: an LFS digest\nif oid.len() != 64 {",
        "if metadata.len() > 1 << 20 {",
        "if bytes.len() <= 64 * 1024 {",
        "let first = &bytes[..4];",
        "for at in (0..40) {",
        "if name.len() > 400 {",
        "#[cfg(test)]\nmod tests {\n    fn a() {\n        Oid::from_str(\"a\");\n    }\n}",
    ] {
        assert_eq!(findings(good), Vec::new(), "{good}");
    }
    let next = findings("// id-lint: a nonce\nlet a = 1;\nif id.len() == 40 {");
    assert_eq!(next.len(), 1, "a reason is for one line");
    let after = findings("#[cfg(test)]\nmod tests {\n}\nlet index = Index::new()?;");
    assert_eq!(after.first().map(|(line, _)| *line), Some(4), "the product code after a test module is read");
}
