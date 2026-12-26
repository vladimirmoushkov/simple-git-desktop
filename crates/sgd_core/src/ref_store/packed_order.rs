//! Whether `packed-refs` is in the order it says it is in. Git finds a name there by halves and trusts the order: in a file that
//! only says it is sorted, it finds one line where another reader finds another, and it ends itself when it lists the file.
//! No program here writes such a file, and none can tell which of its lines are meant. So it is not rewritten: the lines stay as
//! they are, no reference changes, and the person hears which lines they are.

use crate::process::git_error;
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

/// The lines `^<id>` that do not come right after a reference: they say what a tag leads to, and here there is no tag. Git reads no
/// further there ("unexpected line in .git/packed-refs"), and changes no reference.
fn without_a_tag(packed: &[u8]) -> Vec<&[u8]> {
    let mut found = Vec::new();
    let mut after_a_name = false;
    for line in packed.split(|byte| *byte == b'\n') {
        if line.starts_with(b"^") && !after_a_name {
            found.push(line);
        }
        after_a_name = !matches!(line.first(), None | Some(b'#' | b'^'));
    }
    found
}

/// The names on both sides of each place where the order ends, in the order of the file; or a name that is there twice; or one
/// that ends with a carriage return: another program changed the line breaks, and Git finds none of these references then.
fn out_of_order(packed: &[u8]) -> Vec<&[u8]> {
    let mut lines = packed.split(|byte| *byte == b'\n').peekable();
    // (Git's own way to read the first line: words, one blank between them)
    let sorted = lines
        .peek()
        .and_then(|line| line.strip_prefix(b"# pack-refs with:"))
        .is_some_and(|traits| traits.split(|byte| *byte == b' ').any(|word| word == b"sorted"));
    let names = lines
        .filter(|line| !matches!(line.first(), None | Some(b'#' | b'^')))
        .filter_map(|line| line.iter().position(|byte| *byte == b' ').map(|space| &line[space + 1..]));
    let mut found: Vec<&[u8]> = names.clone().filter(|name| name.ends_with(b"\r")).collect();
    if sorted {
        let mut before: Option<&[u8]> = None;
        for name in names {
            if let Some(before) = before.filter(|before| *before >= name) {
                found.extend([before, name]);
            }
            before = Some(name);
        }
    } else {
        // (any order is good, as for Git, which sorts it then)
        let mut seen = HashSet::new();
        found.extend(names.filter(|name| !seen.insert(*name)));
    }
    let mut once = HashSet::new();
    found.retain(|name| once.insert(*name));
    found
}

/// Refuses to go on from the text of a `packed-refs` that is not in order. `path` is the file.
pub(crate) fn refuse(packed: &[u8], path: &Path) -> Result<()> {
    let mut names = out_of_order(packed);
    names.extend(without_a_tag(packed));
    if names.is_empty() {
        return Ok(());
    }
    const SHOWN: usize = 3;
    let shown: Vec<String> =
        names.iter().take(SHOWN).map(|name| String::from_utf8_lossy(name).escape_debug().to_string()).collect();
    let more = names.len().saturating_sub(SHOWN);
    let more = if more > 0 { format!(", and {more} more") } else { String::new() };
    Err(git_error(
        format!(
            "The list of branches in {} has lines Git would not write: {}{more}. Nothing was changed. If you don't know these \
             names, get a fresh clone, or ask someone who knows Git to look at the file.",
            path.display(),
            shown.join(", ")
        ),
        1,
    ))
}

type Stamp = (SystemTime, u64);

/// The same for the repository with this common folder, before anything of it is used. The answer is kept for as long as the
/// file's time and size are the same, as Git keeps what it has read of the file; who holds `packed-refs.lock` asks [`refuse`].
pub(crate) fn check(common: &Path) -> Result<()> {
    static GOOD: Mutex<Option<HashMap<PathBuf, Stamp>>> = Mutex::new(None);
    let path = common.join("packed-refs");
    let unread = |error: std::io::Error| git_error(format!("fatal: cannot read packed-refs: {error}"), 128);
    let stamp = match std::fs::metadata(&path) {
        Ok(file) => file.modified().ok().map(|time| (time, file.len())),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(unread(error)),
    };
    let known = || GOOD.lock().unwrap_or_else(PoisonError::into_inner);
    if stamp.is_some() && known().as_ref().and_then(|good| good.get(&path)).copied() == stamp {
        return Ok(());
    }
    let packed = match crate::held_file::read(&path) {
        Ok(packed) => packed,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(unread(error)),
    };
    refuse(&packed, &path)?;
    // (a file of this moment can still change within the same tick of its clock)
    if let Some(stamp) = stamp.filter(|(time, _)| time.elapsed().is_ok_and(|age| age.as_secs() >= 2)) {
        let mut known = known();
        let good = known.get_or_insert_default();
        if good.len() >= 256 {
            good.clear();
        }
        good.insert(path, stamp);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(packed: &str) -> Vec<String> {
        out_of_order(packed.as_bytes()).iter().map(|name| String::from_utf8_lossy(name).into_owned()).collect()
    }

    #[test]
    fn a_file_that_says_it_is_sorted_has_to_be() {
        let head = "# pack-refs with: peeled fully-peeled sorted \n";
        let body = "1 refs/heads/a\n2 refs/tags/t\n^3\n4 refs/tags/u\n";
        assert!(names(&format!("{head}{body}")).is_empty());
        assert!(names("").is_empty() && names(head).is_empty());
        assert_eq!(names(&format!("{head}{body}5 refs/heads/b\n")), ["refs/tags/u", "refs/heads/b"]);
        assert_eq!(names(&format!("{head}{body}5 refs/tags/u\n")), ["refs/tags/u"]);
        // without that word any order is good, but not a name twice
        for head in ["", "# pack-refs with: peeled fully-peeled \n"] {
            assert!(names(&format!("{head}{body}5 refs/heads/b\n")).is_empty());
            assert_eq!(names(&format!("{head}{body}5 refs/heads/a\n")), ["refs/heads/a"]);
        }
    }

    #[test]
    fn a_line_for_a_tag_comes_after_one() {
        for head in ["", "# pack-refs with: peeled fully-peeled sorted \n"] {
            let found = |body: &str| {
                let text = format!("{head}{body}");
                without_a_tag(text.as_bytes()).iter().map(|line| String::from_utf8_lossy(line).into_owned()).collect()
            };
            let (good, bad): (Vec<String>, Vec<String>) =
                (found("1 refs/heads/a\n2 refs/tags/t\n^3\n"), found("^1\n2 refs/tags/t\n^3\n^4\n"));
            assert_eq!((good.len(), bad.as_slice()), (0, ["^1".to_string(), "^4".to_string()].as_slice()));
        }
    }

    #[test]
    fn a_name_with_a_carriage_return_is_not_the_name() {
        for head in ["", "# pack-refs with: peeled fully-peeled sorted \r\n"] {
            let found = names(&format!("{head}1 refs/heads/a\r\n2 refs/tags/t\r\n^3\r\n"));
            assert_eq!(found, ["refs/heads/a\r", "refs/tags/t\r"]);
        }
    }

    #[test]
    fn the_refusal_names_three_lines_at_most_and_shows_them_escaped() {
        let mut text = "# pack-refs with: sorted\n".to_string();
        for number in (0..5).rev() {
            text += &format!("1 refs/heads/\u{1b}{number}\n");
        }
        let error = refuse(text.as_bytes(), Path::new("packed-refs")).unwrap_err().to_string();
        assert!(error.contains("refs/heads/\\u{1b}4, refs/heads/\\u{1b}3, refs/heads/\\u{1b}2, and 2 more"), "{error}");
        assert!(error.contains("Nothing was changed.") && !error.contains('\u{1b}'), "{error}");
    }
}
