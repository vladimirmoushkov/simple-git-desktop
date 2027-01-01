//! Edits of an index go through `IndexTxn` (`src/native_write/index_txn.rs`), which holds Git's lock, applies Git's rules for
//! the names and writes the file whole; the files of a checkout are written by the engine's own writer. This test reads the
//! sources (without their tests) and finds every index of a repository that is taken to be changed, and every checkout by
//! libgit2. A place that is right as it is stands below with the reason.

use std::path::{Path, PathBuf};

/// File below `src`, the text before the first `(` of what is found, reason.
const JUDGED: &[(&str, &str, &str)] = &[
    ("native_rows.rs", "repo.index", "read again, not changed"),
    ("native_worktree_remove.rs", "repo.index", "goes with its worktree: the writer leaves its entries alone"),
    ("native_write/abort.rs", "repo.read_index", COMPARED),
    ("native_write/commit.rs", "repo.read_index", TREE),
    ("native_write/pick.rs", "repo.read_index", COMPARED),
    ("native_write/pick.rs", "self.repo.read_index", TREE),
    ("network_clone_files.rs", "repo.index", "the sizes and times of files that a new clone has written again"),
    ("network_native.rs", "repository.checkout_head", "the first checkout of a clone, into an empty folder"),
];

const COMPARED: &str =
    "compared with HEAD, not written; what it remembers of its trees is forgotten first where it is wrong";
const TREE: &str = "written as a tree, not changed";

/// The places in `text`: line and what stands before the parenthesis.
fn places(text: &str) -> Vec<(usize, String)> {
    let mut lines: Vec<&str> = text.lines().collect();
    let tests = |pair: &[&str]| pair[0].starts_with("#[cfg(") && pair[0].contains("test") && pair[1].contains("mod ");
    if let Some(at) = lines.windows(2).position(|pair| tests(pair) && pair[1].ends_with('{')) {
        lines.truncate(at);
    }
    let mut found = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        let line = line.split("//").next().unwrap_or("");
        let words = |end: usize| {
            let begin = line[..end].rfind(|c: char| !c.is_alphanumeric() && !"_.".contains(c)).map_or(0, |i| i + 1);
            line[begin..end].to_string()
        };
        for call in [".index()", ".read_index()"] {
            let Some(start) = line.find(call) else { continue };
            let changes = [".add", ".remove", ".clear(", ".write(", ".conflict_remove(", ".update_all("];
            if line.contains("let mut ")
                || line[..start].contains("&mut ")
                || changes.iter().any(|word| line[start + call.len()..].contains(word))
            {
                found.push((at + 1, words(start + call.len() - 2)));
            }
        }
        for call in [".checkout_head(", ".checkout_tree(", ".checkout_index("] {
            if let Some(start) = line.find(call) {
                found.push((at + 1, words(start + call.len() - 1)));
            }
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
fn an_index_is_edited_through_its_transaction() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&source, &mut files);
    files.sort();
    assert!(files.len() > 50, "the sources were not found in {}", source.display());
    let (mut wrong, mut used) = (Vec::new(), Vec::new());
    for file in &files {
        let name = file.strip_prefix(&source).unwrap().to_string_lossy().replace('\\', "/");
        if name.ends_with("_tests.rs") {
            continue;
        }
        for (line, what) in places(&std::fs::read_to_string(file).unwrap()) {
            match JUDGED.iter().position(|(file, known, _)| *file == name && *known == what) {
                Some(at) if !used.contains(&at) => used.push(at),
                _ => wrong.push(format!("src/{name}:{line}: `{what}`: index edits go through IndexTxn")),
            }
        }
    }
    for (at, (file, what, _)) in JUDGED.iter().enumerate() {
        if !used.contains(&at) {
            wrong.push(format!("src/{file}: `{what}` is listed and has no such place: take it off the list"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn the_lint_finds_each_kind_of_place() {
    let text = "
    let mut index = repo.index()?;
    repo.index()?.add(&entry)?;
    change(&mut self.repo.read_index()?);
    repo.checkout_tree(&tree, None)?;
    let index = repo.index()?;
    // let mut index = repo.index()?;
#[cfg(test)]
mod tests {
    let mut index = repo.index()?;
";
    let found: Vec<_> = places(text).into_iter().map(|(line, what)| format!("{line} {what}")).collect();
    assert_eq!(found, ["2 repo.index", "3 repo.index", "4 self.repo.read_index", "5 repo.checkout_tree"]);
}

/// `Index::add_written` doesn't ask what is in the object. It is called where `Stored` says that the store has written it.
#[test]
fn an_entry_goes_in_without_a_question_in_one_place() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&source, &mut files);
    let calls = files.iter().flat_map(|file| {
        let count = std::fs::read_to_string(file).unwrap().matches(".add_written(").count();
        std::iter::repeat_n(file.strip_prefix(&source).unwrap().to_string_lossy().replace('\\', "/"), count)
    });
    assert_eq!(calls.collect::<Vec<_>>(), ["native_write/index_txn.rs"]);
}
