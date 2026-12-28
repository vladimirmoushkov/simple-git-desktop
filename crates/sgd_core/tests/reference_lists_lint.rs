//! A folder of references that cannot be opened makes a list of them short. Whoever decides about a loss with such a list
//! gets an error; whoever only informs or optimises goes on without the folder. Which of the two each caller is, in libgit2
//! and here, stands in the tables of patch 123 in `third_party/libgit2-sys/README.md`. This test counts the callers in the
//! sources, so that a new one cannot come without a line there.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const IN_C: &[&str] = &[
    "git_reference_iterator_new(",
    "git_reference_iterator_glob_new(",
    "git_reference__iterator_readable(",
    "git_reference_foreach(",
    "git_reference_foreach_name(",
    "git_reference_foreach_glob(",
    "git_reference_list(",
    "git_refdb_iterator(",
    "git_branch_iterator_new(",
    "git_tag_foreach(",
    "git_tag_list(",
    "git_tag_list_match(",
    "git_revwalk_push_glob(",
    "git_revwalk_hide_glob(",
    "git_revwalk__push_glob(",
];

const IN_RUST: &[&str] = &[
    ".references()",
    ".references_glob(",
    ".branches(None)",
    ".branches(Some(",
    ".hide_glob(",
    ".push_glob(",
    ".tag_names(",
    ".tag_foreach(",
    "as_far_as_readable(",
    "names_and_shut(",
    "branches_below(",
    "branches_to_show(",
    "::all_below(",
    "why_not_all(",
];

/// Where the ways to a list are made.
const NOT_CALLERS: &[&str] = &["libgit2/refs.c", "libgit2/refdb.c", "sgd_core/ref_store/listing.rs"];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn sources(folder: &Path, extension: &str, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, extension, files);
        } else if path.extension().is_some_and(|its| its == extension) {
            files.push(path);
        }
    }
}

/// How many lines call one of `ways`. A line that begins a function is none, nor is a comment.
fn callers(text: &str, ways: &[&str]) -> usize {
    let is_call = |line: &&str| {
        let code = line.split("//").next().unwrap_or("");
        let is_definition = code.starts_with(|first: char| first.is_ascii_alphabetic()) || code.contains("fn ");
        !is_definition && ways.iter().any(|way| code.contains(way))
    };
    text.lines().filter(is_call).count()
}

fn in_the_sources() -> BTreeMap<String, usize> {
    let mut found = BTreeMap::new();
    let mut count = |folder: PathBuf, named: &str, extension: &str, ways: &[&str]| {
        let mut files = Vec::new();
        sources(&folder, extension, &mut files);
        assert!(!files.is_empty(), "no sources in {}", folder.display());
        for file in files {
            let place = file.strip_prefix(&folder).unwrap().to_string_lossy().replace('\\', "/");
            let name = format!("{named}/{place}");
            if NOT_CALLERS.contains(&name.as_str()) || name.ends_with("tests.rs") || name.contains("/tests/") {
                continue;
            }
            let calls = callers(&String::from_utf8_lossy(&std::fs::read(&file).unwrap()), ways);
            if calls > 0 {
                found.insert(name, calls);
            }
        }
    };
    count(root().join("third_party/libgit2-sys/libgit2/src/libgit2"), "libgit2", "c", IN_C);
    for entry in std::fs::read_dir(root().join("crates")).unwrap() {
        let krate = entry.unwrap().path();
        if krate.join("src").is_dir() {
            count(krate.join("src"), &krate.file_name().unwrap().to_string_lossy(), "rs", IN_RUST);
        }
    }
    found
}

/// The lines `| file | calls | what for | what then |` of the section.
fn in_the_tables(section: &str) -> BTreeMap<String, usize> {
    let mut found = BTreeMap::new();
    for line in section.lines() {
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        let [_, file, calls, _, then, _] = cells[..] else { continue };
        let Ok(calls) = calls.parse::<usize>() else { continue };
        assert!(["error", "goes on"].iter().any(|word| then.starts_with(word)), "neither of the two: {line}");
        *found.entry(file.trim_matches('`').to_string()).or_default() += calls;
    }
    found
}

#[test]
fn every_caller_of_a_list_of_references_says_what_a_short_one_would_do() {
    let readme = std::fs::read_to_string(root().join("third_party/libgit2-sys/README.md")).unwrap();
    let start = readme.find("\n### 123. ").expect("the section of patch 123") + 1;
    let section = &readme[start..];
    let section =
        &section[..section[4..].find("\n## ").into_iter().chain(section[4..].find("\n### ")).min().unwrap() + 4];
    let (said, found) = (in_the_tables(section), in_the_sources());
    assert!(found.len() > 15, "the sources were not read: {found:?}");
    let files: std::collections::BTreeSet<&String> = said.keys().chain(found.keys()).collect();
    let wrong: Vec<String> = files
        .into_iter()
        .filter(|file| said.get(*file) != found.get(*file))
        .map(|file| {
            let of = |map: &BTreeMap<String, usize>| map.get(file).copied().unwrap_or(0);
            format!("{file}: {} calls, and {} in the tables of patch 123", of(&found), of(&said))
        })
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_call_is_told_from_a_definition_and_a_comment() {
    let text =
        "int git_reference_list(\n\tif ((error = git_reference_list(&arr, repo)) < 0)\n// git_reference_list(x)\n";
    assert_eq!(callers(text, IN_C), 1);
    let text = "fn names_and_shut(repo: &Repository) {\n    let all = repo.references()?;\n    // .references()\n}\n";
    assert_eq!(callers(text, IN_RUST), 1);
}
