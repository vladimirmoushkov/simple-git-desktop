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

/// The lines that Git reads no further at ("unexpected line in .git/packed-refs", "unterminated line"), and changes no reference:
/// - `^<id>`, what a tag leads to, without a reference right before it, or with an id of another length;
/// - a comment. Only the first line can begin with `#`, and has to say what `git pack-refs` says there;
/// - the last line when it has no line break: the file was cut off, maybe in the middle of a name.
fn out_of_place(packed: &[u8]) -> Vec<&[u8]> {
    let mut found = Vec::new();
    // the length of the id in the line before, when that is a reference
    let mut before = None;
    let mut rest = packed;
    while !rest.is_empty() {
        let end = rest.iter().position(|byte| *byte == b'\n');
        let line = &rest[..end.unwrap_or(rest.len())];
        let is_right = match line.first() {
            Some(b'^') => before == Some(line.len() - 1) && line[1..].iter().all(u8::is_ascii_hexdigit),
            Some(b'#') => rest.len() == packed.len() && line.starts_with(HEADER),
            _ => true,
        };
        if !is_right || end.is_none() {
            found.push(line);
        }
        before = match line.first() {
            Some(b'^' | b'#') => None,
            _ => line.iter().position(|byte| *byte == b' '),
        };
        rest = end.map_or(&[], |end| &rest[end + 1..]);
    }
    found
}

/// How the first line begins.
const HEADER: &[u8] = b"# pack-refs with:";

/// The names on both sides of each place where the order ends, in the order of the file; or a name that is there twice; or one
/// that ends with a carriage return: another program changed the line breaks, and Git finds none of these references then.
fn out_of_order(packed: &[u8]) -> Vec<&[u8]> {
    let mut lines = packed.split(|byte| *byte == b'\n').peekable();
    // (Git's own way to read the first line: words, one blank between them)
    let sorted = lines
        .peek()
        .and_then(|line| line.strip_prefix(HEADER))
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
    names.extend(out_of_place(packed));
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
    fn a_line_that_git_reads_no_further_at_is_out_of_place() {
        const HEAD: &str = "# pack-refs with: peeled fully-peeled sorted \n";
        const GOOD: &str = "12 refs/heads/a\n34 refs/tags/t\n^aB\n";
        for (text, found) in [
            (String::new(), &[] as &[&str]),
            (HEAD.to_string(), &[]),
            (GOOD.to_string(), &[]),
            (format!("{HEAD}{GOOD}"), &[]),
            (format!("{HEAD}^12\n{GOOD}^56\n"), &["^12", "^56"]),
            (format!("{HEAD}{GOOD}78 refs/tags/u\n^123\n"), &["^123"]),
            (format!("{HEAD}{GOOD}78 refs/tags/u\n^1x\n"), &["^1x"]),
            (format!("{HEAD}{GOOD}78 refs/tags/u\n^12 \n"), &["^12 "]),
            (format!("{HEAD}{GOOD}78 refs/tags/u\n^\n"), &["^"]),
            (format!("# mine\n{GOOD}"), &["# mine"]),
            (format!("{HEAD}# mine\n{GOOD}#\n"), &["# mine", "#"]),
            (format!("{HEAD}{HEAD}{GOOD}"), &[HEAD.trim_end_matches('\n')]),
            (HEAD.trim_end().to_string(), &[HEAD.trim_end()]),
            (format!("{HEAD}{GOOD}78 refs/ta"), &["78 refs/ta"]),
            (format!("{HEAD}{GOOD}7"), &["7"]),
            (format!("{HEAD}{}", GOOD.trim_end()), &["^aB"]),
        ] {
            let is: Vec<_> =
                out_of_place(text.as_bytes()).iter().map(|line| std::str::from_utf8(line).unwrap()).collect();
            assert_eq!(is, found, "{text:?}");
            assert_eq!(refuse(text.as_bytes(), Path::new("packed-refs")).is_ok(), found.is_empty(), "{text:?}");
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
