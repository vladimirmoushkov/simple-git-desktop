//! What a link is, `src/links.rs` says and nobody else: Windows gives the attribute 0x400 to links and junctions, but to every
//! folder of OneDrive and every deduplicated file too, and one that is taken for a link is not looked into before it is
//! deleted. This test reads the sources and finds the attribute in code. A place that needs it is entered below.

use std::path::{Path, PathBuf};

/// File below `src`, how often, reason.
const JUDGED: &[(&str, usize, &str)] = &[
    (
        "lfs/part.rs",
        1,
        "each file that a driver answers for, also one that is no link (OneDrive, deduplicated), is asked by its name as before; \
         the handle does not follow, and what it says of such a file was not proved to be the same",
    ),
    (
        "plain_file.rs",
        1,
        "what is left to the reading by its name is no question about links: each file whose content a driver or another program \
         brings (OneDrive, deduplicated, packed), as it could be opened as a reparse point without that",
    ),
    ("submodule_folder.rs", 1, "a test asks whether the mark is there, which is no link"),
];

const WORDS: &[&str] = &["0x400", "0x0400", "0x0000_0400", "0x00000400", "ATTRIBUTE_REPARSE_POINT"];

fn asks_for_the_attribute(line: &str) -> bool {
    let code = line.split("//").next().unwrap_or("");
    let is_word = |at: usize, word: &str| {
        let next = code[at + word.len()..].chars().next();
        !next.is_some_and(|next| next.is_ascii_hexdigit() || next == '_')
    };
    WORDS.iter().any(|word| code.match_indices(word).any(|(at, _)| is_word(at, word)))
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
fn only_one_place_says_what_a_link_is() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&source, &mut files);
    files.sort();
    assert!(files.len() > 50, "the sources were not found in {}", source.display());
    let mut wrong = Vec::new();
    for file in &files {
        let name = file.strip_prefix(&source).unwrap().to_string_lossy().replace('\\', "/");
        let text = std::fs::read_to_string(file).unwrap();
        let found: Vec<usize> =
            text.lines().enumerate().filter(|(_, line)| asks_for_the_attribute(line)).map(|(at, _)| at + 1).collect();
        let judged = JUDGED.iter().find(|(file, ..)| *file == name).map_or(0, |(_, count, _)| *count);
        if found.len() != judged {
            wrong.push(format!("src/{name}: lines {found:?}, and {judged} judged: ask `links::is_link`"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn the_attribute_is_found_in_code_and_not_in_words() {
    for line in [
        "if meta.file_attributes() & 0x400 != 0 {",
        "const REPARSE_POINT: u32 = 0x400;",
        "FILE_ATTRIBUTE_REPARSE_POINT",
    ] {
        assert!(asks_for_the_attribute(line), "{line}");
    }
    for line in ["// the attribute 0x400", "const BIG: u32 = 0x4000_0000;", "0x400_0000", "OPEN_REPARSE_POINT"] {
        assert!(!asks_for_the_attribute(line), "{line}");
    }
}
