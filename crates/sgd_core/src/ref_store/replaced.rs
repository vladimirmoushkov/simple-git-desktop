//! Whether `git replace` left anything in a repository: a reference below `refs/replace/`, whose object Git reads in the
//! place of the one it is named after. libgit2 does not.
//!
//! This is asked before every write, so it does not go through all the references: only the folder `refs/replace` and that
//! part of `packed-refs` are looked at.

use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read, Result, Seek, SeekFrom};
use std::path::Path;

const NAMES: &[u8] = b"refs/replace/";

/// Whether the repository with this common folder has a replaced object. What cannot be read is an error, never "none": a
/// caller goes on only after `Ok(false)`. That is so for a reftable too, which has no lookup by prefix here yet.
/// Only `write_guard` asks this so far, which refuses every write to a reftable anyway. A read must not stop for that error:
/// the reads keep their own question until the tables can be looked through here.
///
/// `GIT_REPLACE_REF_BASE` names other references; `config_context` refuses to read or write while it is set.
pub(crate) fn has_replaced(common: &Path) -> Result<bool> {
    if super::uses_tables(common)? {
        return Err(std::io::Error::other("replaced objects are not looked for in a reftable yet"));
    }
    // `git pack-refs` writes the packed line before it deletes the file, so a reference that moves is seen in one of them
    Ok(has_file(&common.join("refs").join("replace"))? || is_packed(&common.join("packed-refs"))?)
}

/// `Ok(None)` when there is nothing of that name.
fn if_there<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Anything but a folder counts, at any depth: a file under a name Git would not take for a reference only makes the answer
/// more careful.
fn has_file(folder: &Path) -> Result<bool> {
    let Some(entries) = if_there(std::fs::read_dir(folder))? else { return Ok(false) };
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || has_file(&entry.path())? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_packed(path: &Path) -> Result<bool> {
    let Some(file) = if_there(File::open(path))? else { return Ok(false) };
    let end = file.metadata()?.len();
    let mut file = BufReader::with_capacity(1024, file);
    let mut line = Vec::new();
    file.read_until(b'\n', &mut line)?;
    let is_sorted = line.starts_with(b"# pack-refs with:")
        && line.trim_ascii_end().split(|b| *b == b' ').any(|word| word == b"sorted");
    if !is_sorted {
        file.rewind()?;
        let mut all = Vec::new();
        file.read_to_end(&mut all)?;
        return Ok(all
            .split(|byte| *byte == b'\n')
            .any(|line| name_of(line).is_some_and(|name| name.starts_with(NAMES))));
    }
    // The first line whose name is not before `refs/replace/` starts at `low` or later, and before `high` or there.
    let (mut low, mut high) = (line.len() as u64, end);
    while low < high {
        let middle = low + (high - low) / 2;
        // the first line that starts at `middle` or after it
        let mut start = middle;
        if middle > low {
            file.seek(SeekFrom::Start(middle - 1))?;
            line.clear();
            start = middle - 1 + file.read_until(b'\n', &mut line)? as u64;
        } else {
            file.seek(SeekFrom::Start(low))?;
        }
        // (a line `^<id>` belongs to the reference above it and has no name)
        let mut after = start;
        let is_before = loop {
            line.clear();
            let read = file.read_until(b'\n', &mut line)? as u64;
            if read == 0 || after >= high {
                break false;
            }
            after += read;
            if let Some(name) = name_of(&line) {
                break name < NAMES;
            }
        };
        if is_before { low = after } else { high = middle }
    }
    file.seek(SeekFrom::Start(low))?;
    loop {
        line.clear();
        if file.read_until(b'\n', &mut line)? == 0 {
            return Ok(false);
        }
        if let Some(name) = name_of(&line) {
            return Ok(name.starts_with(NAMES));
        }
    }
}

/// The name in a line `<id> <name>`.
fn name_of(line: &[u8]) -> Option<&[u8]> {
    if line.starts_with(b"#") || line.starts_with(b"^") {
        return None;
    }
    let space = line.iter().position(|byte| *byte == b' ')?;
    Some(line[space + 1..].trim_ascii_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "# pack-refs with: peeled fully-peeled sorted \n";

    struct Folder(std::path::PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let folder = std::env::temp_dir().join(format!("sgd-replaced-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(folder.join("refs")).unwrap();
            Folder(folder)
        }

        fn packed(&self, text: &str) -> bool {
            std::fs::write(self.0.join("packed-refs"), text).unwrap();
            has_replaced(&self.0).unwrap()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn line(name: &str, peeled: bool) -> String {
        let id = "0123456789".repeat(4);
        if peeled { format!("{id} {name}\n^{id}\n") } else { format!("{id} {name}\n") }
    }

    /// Every number of references before and after, so that the search ends at every kind of edge.
    #[test]
    fn a_packed_one_is_found_wherever_it_stands() {
        let folder = Folder::new("packed");
        assert!(!has_replaced(&folder.0).unwrap());
        assert!(!folder.packed(""));
        assert!(!folder.packed(HEADER));
        for before in 0..12 {
            for after in 0..12 {
                for peeled in [false, true] {
                    let mut text = String::new();
                    for index in 0..before {
                        text.push_str(&line(
                            &format!("refs/heads/{}{index:02}", "long/".repeat(index % 5)),
                            peeled && index % 2 == 0,
                        ));
                    }
                    let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
                    if !peeled {
                        lines.sort_by_key(|line| line[41..].to_string());
                    }
                    let first = if peeled { text.clone() } else { lines.concat() };
                    let last: String = (0..after)
                        .map(|index| line(&format!("refs/tags/v{index:02}"), peeled && index % 3 == 0))
                        .collect();
                    let one = line("refs/replace/0123456789012345678901234567890123456789", false);
                    let near = line("refs/replaced", false);
                    for header in [HEADER, ""] {
                        // names that are not in order stand only in a file that does not say they are
                        if header.is_empty() || !peeled {
                            assert!(
                                !folder.packed(&format!("{header}{first}{near}{last}")),
                                "{before} {after} {peeled}"
                            );
                            assert!(!folder.packed(&format!("{header}{first}{last}")), "{before} {after} {peeled}");
                            assert!(folder.packed(&format!("{header}{first}{one}{last}")), "{before} {after} {peeled}");
                        }
                    }
                }
            }
        }
        let tags: String = (0..40).map(|index| line(&format!("refs/heads/v{index:02}"), true)).collect();
        assert!(!folder.packed(&format!("{HEADER}{tags}")));
        let one = line("refs/replace/0123456789012345678901234567890123456789", false);
        assert!(folder.packed(&format!("{HEADER}{tags}{one}{}", tags.replace("heads", "tags"))));
        assert!(folder.packed(&format!("{HEADER}{tags}{}", one.trim_end())));
    }

    #[test]
    fn a_loose_one_is_a_file_at_any_depth() {
        let folder = Folder::new("loose");
        let below = folder.0.join("refs").join("replace").join("a").join("b");
        std::fs::create_dir_all(&below).unwrap();
        assert!(!has_replaced(&folder.0).unwrap(), "empty folders");
        std::fs::write(below.join("c"), "x").unwrap();
        assert!(has_replaced(&folder.0).unwrap());
    }

    #[test]
    fn what_cannot_be_read_is_an_error() {
        let folder = Folder::new("unread");
        std::fs::create_dir(folder.0.join("packed-refs")).unwrap();
        assert!(has_replaced(&folder.0).is_err(), "a folder in the place of packed-refs");
        std::fs::remove_dir(folder.0.join("packed-refs")).unwrap();
        std::fs::write(folder.0.join("refs").join("replace"), "x").unwrap();
        assert!(has_replaced(&folder.0).is_err(), "a file in the place of refs/replace");
        std::fs::remove_file(folder.0.join("refs").join("replace")).unwrap();
        std::fs::create_dir(folder.0.join("reftable")).unwrap();
        std::fs::write(
            folder.0.join("config"),
            "[core]\n\trepositoryformatversion = 1\n[extensions]\n\trefstorage = reftable\n",
        )
        .unwrap();
        assert!(has_replaced(&folder.0).is_err(), "a table");
    }
}
