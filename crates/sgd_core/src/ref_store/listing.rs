//! The branches of a repository, without going through every other reference: libgit2 reads all of `packed-refs` into a table
//! and makes an object of each line, which with thousands of branches is most of a branch list.

use crate::object_id::Format;
use git2::{Oid, ReferenceType, Repository};
use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::Path;

/// A reference's full name and its id, or None for a symbolic one.
pub(crate) type Found = (String, Option<Oid>);

/// Where the local and the remote-tracking branches are.
pub(crate) const BRANCHES: [&str; 2] = ["refs/heads/", "refs/remotes/"];

/// Whether a reference can have this name.
pub(crate) fn is_a_name(name: &str) -> bool {
    name.starts_with("refs/") && git2::Reference::is_valid_name(name)
}

/// What a list does with a name, wherever it was read.
#[derive(Debug, PartialEq, Eq)]
enum Listed {
    Yes,
    /// No reference can have the name. The list goes on without it, as `git for-each-ref` does, which warns: a program that
    /// does not check names wrote it, and the other branches are all there.
    LeftOut,
    /// The name could lead to another file than its own, or to a folder: there is no list then (`git for-each-ref` ends too).
    Refused,
}

fn listed(name: &str) -> Listed {
    if is_a_name(name) {
        Listed::Yes
    } else if name.split('/').any(|part| matches!(part, "" | "." | "..")) {
        Listed::Refused
    } else {
        Listed::LeftOut
    }
}

/// The references below `folders` (`refs/heads/` and the like, one after the other in the alphabet), in no order. None when
/// they cannot be listed, or one has a name that is not text or not safe. A name that no reference can have is left out
/// (tests/native_broken_names.rs compares the lists with Git's).
///
/// None as well while another program holds the file of one of them (Windows): libgit2 leaves out what it cannot read, as Git
/// does, and a branch that is only held would look deleted.
///
/// The answer is libgit2's: what is not as Git writes it, or could be the same name twice, is left to libgit2.
pub(crate) fn branches_below(repo: &Repository, folders: &[&str]) -> Option<Vec<Found>> {
    if let Some(found) = from_files(repo, folders) {
        return Some(found);
    }
    let is_held = || crate::held_file::one_is_held(repo.commondir(), folders);
    if is_held() {
        return None;
    }
    let mut found = Vec::new();
    for reference in repo.references().ok()? {
        let reference = reference.ok()?;
        let name = reference.name_bytes();
        if folders.iter().any(|folder| name.starts_with(folder.as_bytes())) {
            let target = reference.target().filter(|_| reference.kind() == Some(ReferenceType::Direct));
            let name = reference.name().ok()?;
            match listed(name) {
                Listed::Yes if target.is_some_and(|id| id.is_zero()) && repo.commondir().join(name).is_file() => {}
                Listed::Yes => found.push((name.to_string(), target)),
                Listed::LeftOut => {}
                Listed::Refused => return None,
            }
        }
    }
    (!is_held()).then_some(found)
}

/// The names under which the files hold the reference `full`, with its accents in one piece or in several, as they are written:
/// of a loose reference the names of its folders and its file, of a packed one the name in `packed-refs`. (A list of loose
/// references puts them together with `core.precomposeunicode`, and so can't tell.) Reftables hold each name for itself: there
/// the answer is empty, and so it is where no such disk can be.
pub(crate) fn stored_alike(common: &Path, full: &str) -> anyhow::Result<Vec<String>> {
    let mut found = files_alike(common, full)?;
    for name in packed_alike(common, full)? {
        if !found.contains(&name) {
            found.push(name);
        }
    }
    Ok(found)
}

/// Whether a write to the reference `full` would lead to a branch with the other spelling of its accents. `is_listed`: the
/// list of the references has `full`. A file that a list gives this name is its own, however it is spelled, and is written
/// as Git does. Without a file, the new one would answer for a packed name of the other spelling as well, which Git lets
/// happen (tests/native_typed_names.rs).
pub(crate) fn meets_another(common: &Path, full: &str, is_listed: bool) -> anyhow::Result<bool> {
    let is_another = |names: &[String]| names.iter().any(|name| name != full);
    let files = files_alike(common, full)?;
    Ok(if files.is_empty() { is_another(&packed_alike(common, full)?) } else { !is_listed && is_another(&files) })
}

fn files_alike(common: &Path, full: &str) -> anyhow::Result<Vec<String>> {
    use crate::same_names::{both_accents, composed};
    if full.is_ascii() || !both_accents() || super::has_tables(common) {
        return Ok(Vec::new());
    }
    let unreadable = |error: std::io::Error| {
        crate::process::git_error(
            format!("fatal: the branches and tags cannot be read ({error}); nothing was changed"),
            128,
        )
    };
    let mut found = vec![String::new()];
    for part in full.split('/') {
        let mut next = Vec::new();
        for above in &found {
            let entries = match std::fs::read_dir(common.join(above)) {
                Ok(entries) => entries,
                Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => continue,
                Err(error) => return Err(unreadable(error)),
            };
            for entry in entries {
                let name = entry.map_err(unreadable)?.file_name();
                let Some(name) = name.to_str().filter(|name| composed(name) == composed(part)) else { continue };
                next.push(if above.is_empty() { name.to_string() } else { format!("{above}/{name}") });
            }
        }
        found = next;
    }
    found.retain(|name| common.join(name).is_file());
    Ok(found)
}

fn packed_alike(common: &Path, full: &str) -> anyhow::Result<Vec<String>> {
    use crate::same_names::{both_accents, is_one_file};
    let mut found = Vec::new();
    if full.is_ascii() || !both_accents() || super::has_tables(common) {
        return Ok(found);
    }
    let packed = crate::network_packed::read_file(common)?.unwrap_or_default();
    for line in packed.split(|byte| *byte == b'\n').filter(|line| !line.starts_with(b"#") && !line.starts_with(b"^")) {
        if let Ok(line) = std::str::from_utf8(line)
            && let Some((_, name)) = line.trim_end().split_once(' ')
            && is_one_file(name, full)
        {
            found.push(name.to_string());
        }
    }
    Ok(found)
}

/// The branch `name`, as the files spell it, for a write that takes the reference away: its file goes under every spelling on a
/// disk of a Mac, its line in `packed-refs` only under its own, and the branch would come back. Two spellings in the files are
/// two references of which such a disk can keep one: that is refused.
pub(crate) fn one_spelling(repo: &Repository, name: &str, operation: &str) -> anyhow::Result<String> {
    let mut stored = stored_alike(repo.commondir(), &format!("refs/heads/{name}"))?;
    if stored.len() > 1 {
        return Err(crate::process::unsupported_error(
            operation,
            format!(
                "the branch '{name}' is stored under two spellings, with its accents in one piece and in several, and this disk \
                 takes them for one file; nothing was changed"
            ),
        ));
    }
    let only = stored.pop();
    Ok(only.and_then(|full| full.strip_prefix("refs/heads/").map(str::to_string)).unwrap_or_else(|| name.to_string()))
}

fn from_files(repo: &Repository, folders: &[&str]) -> Option<Vec<Found>> {
    let common = repo.commondir();
    if super::has_tables(common) {
        return None;
    }
    // (first the files: `git pack-refs` writes the packed line before it deletes the file)
    let mut names = Vec::new();
    for folder in folders {
        walk(&common.join(folder.trim_end_matches('/')), folder, &mut names)?;
    }
    let folds = crate::network_packed::ignores_case(repo) || cfg!(any(windows, target_os = "macos"));
    if folds && !names.iter().all(|name| name.is_ascii()) {
        return None; // (a letter can be written in more than one way)
    }
    let mut found = Vec::with_capacity(names.len());
    let mut loose = HashSet::with_capacity(names.len());
    for name in names {
        let target = if name.len() < TOO_LONG {
            let reference = repo.find_reference(&name).ok()?;
            match reference.kind()? {
                ReferenceType::Direct => Some(reference.target()?),
                ReferenceType::Symbolic => None,
            }
        } else {
            of_long_name(&common.join(&name), Format::of(repo).ok()?)?
        };
        loose.insert(if folds { name.to_lowercase() } else { name.clone() });
        // (a file with zeros is a broken reference, and hides a packed one of its name, as for Git)
        if target.is_some_and(|id| id.is_zero()) {
            continue;
        }
        found.push((name, target));
    }
    let packed = match crate::held_file::read(common.join("packed-refs")) {
        Ok(packed) => packed,
        Err(error) if error.kind() == ErrorKind::NotFound => return Some(found),
        Err(_) => return None,
    };
    let files = found.len();
    add_packed(&packed, Format::of(repo).ok()?, folders, &mut found)?;
    if loose.is_empty() {
        return Some(found);
    }
    let mut kept = found.split_off(files);
    if folds {
        // the same name with other capitals in both places: which of them there is, libgit2 says
        let of_file: HashSet<&str> = found.iter().map(|one| one.0.as_str()).collect();
        if kept.iter().any(|one| loose.contains(&one.0.to_lowercase()) && !of_file.contains(one.0.as_str())) {
            return None;
        }
        kept.retain(|one| !of_file.contains(one.0.as_str()));
    } else {
        kept.retain(|one| !loose.contains(&one.0));
    }
    found.append(&mut kept);
    Some(found)
}

/// libgit2 opens no reference with a name of so many bytes (tests/native_deep_disk.rs).
const TOO_LONG: usize = 1024;

/// What the file of such a reference holds; zeros when that is no id (a broken reference). `None` when it can't be read.
fn of_long_name(file: &Path, ids: Format) -> Option<Option<Oid>> {
    let content = crate::held_file::read(file).ok()?;
    if content.starts_with(b"ref:") {
        return Some(None);
    }
    let id = || {
        let (id, rest) = content.split_at_checked(ids.hex_len())?;
        let is_whole = rest.first().is_none_or(u8::is_ascii_whitespace);
        ids.parse(&std::str::from_utf8(id).ok()?.to_ascii_lowercase()).ok().filter(|_| is_whole)
    };
    Some(Some(id().unwrap_or(ids.zero())))
}

/// The references below `folders` that have a file of their own, as far as they can be listed.
pub(crate) fn loose_below(common: &Path, folders: &[&str]) -> Vec<String> {
    let mut names = Vec::new();
    for folder in folders {
        let _ = walk(&common.join(folder.trim_end_matches('/')), folder, &mut names);
    }
    names
}

/// Adds the names of the files below `folder`, without the locks and what else no reference can be called.
fn walk(folder: &Path, prefix: &str, names: &mut Vec<String>) -> Option<()> {
    // (a list and no call for each folder: names come from other people, and a stack is small)
    let mut left = vec![(folder.to_path_buf(), prefix.to_string())];
    while let Some((folder, prefix)) = left.pop() {
        let entries = match std::fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        for entry in entries {
            let entry = entry.ok()?;
            let name = format!("{prefix}{}", entry.file_name().to_str()?);
            let kind = entry.file_type().ok()?;
            if kind.is_dir() {
                left.push((entry.path(), format!("{name}/")));
            } else if !kind.is_file() {
                return None;
            } else if is_a_name(&name) {
                names.push(name); // (a lock is none; and a file's name is always a safe one)
            }
        }
    }
    Some(())
}

/// Adds the lines of `packed-refs` below `folders`. None when a line is not as Git writes it, or the names are not in order.
fn add_packed(packed: &[u8], ids: Format, folders: &[&str], found: &mut Vec<Found>) -> Option<()> {
    if !packed.is_empty() && !packed.ends_with(b"\n") {
        return None;
    }
    let mut before: &[u8] = b"";
    for line in packed.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
        if matches!(line[0], b'#' | b'^') {
            continue;
        }
        let (id, name) = line.split_at_checked(ids.hex_len())?;
        let name = name.strip_prefix(b" ")?;
        if name <= before || name.ends_with(b"\r") {
            return None;
        }
        before = name;
        if folders.iter().any(|folder| name.starts_with(folder.as_bytes())) {
            let id = ids.parse(std::str::from_utf8(id).ok()?).ok()?;
            let name = std::str::from_utf8(name).ok()?;
            match listed(name) {
                Listed::Yes => found.push((name.to_string(), Some(id))),
                Listed::LeftOut => {}
                Listed::Refused => return None,
            }
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_does_not_hide_the_branch_with_the_other_spelling() {
        let folder = std::env::temp_dir().join(format!("sgd-alike-{}", crate::revisions::unique_name()));
        let (pieces, whole) = ("refs/heads/ce\u{301}", "refs/heads/c\u{e9}");
        std::fs::create_dir_all(folder.join("refs/heads")).unwrap();
        crate::same_names::AS_A_MAC.set(true);
        let meets = |name: &str, is_listed: bool| meets_another(&folder, name, is_listed).unwrap();
        assert!(!meets(pieces, false) && !meets(whole, false), "nothing is there");
        std::fs::write(folder.join(pieces), "1\n").unwrap();
        // the file: a list has it in one piece, and then it is written under this name; a name that no list has is not it
        assert!(!meets(pieces, false) && !meets(whole, true) && meets(whole, false));
        std::fs::write(folder.join("packed-refs"), format!("{} {pieces}\n", "1".repeat(40))).unwrap();
        assert!(!meets(whole, true), "the file has hidden the packed one before");
        std::fs::remove_file(folder.join(pieces)).unwrap();
        assert!(!meets(pieces, true) && meets(whole, false) && meets(whole, true), "packed only");
        crate::same_names::AS_A_MAC.set(false);
        assert!(cfg!(target_os = "macos") || !meets(whole, false), "elsewhere they are two names");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_name_no_reference_can_have_is_left_out_without_the_slow_way() {
        let id = "1".repeat(40);
        let lines = |names: &[&str]| names.iter().map(|name| format!("{id} {name}\n")).collect::<String>();
        let read = |names: &[&str]| {
            let mut found = Vec::new();
            add_packed(lines(names).as_bytes(), Format::Sha1, &["refs/heads/"], &mut found)?;
            Some(found.into_iter().map(|one| one.0).collect::<Vec<_>>())
        };
        let names = ["refs/heads/a", "refs/heads/sp ace", "refs/heads/x.lock", "refs/heads/z"];
        assert_eq!(read(&names).unwrap(), ["refs/heads/a", "refs/heads/z"]);
        assert_eq!(read(&["refs/heads/a", "refs/heads/tr/"]), None);
        assert_eq!(
            read(&["refs/heads/a", "refs/tags/tr/"]).unwrap(),
            ["refs/heads/a"],
            "no branch: nothing is made of it"
        );
    }
}
