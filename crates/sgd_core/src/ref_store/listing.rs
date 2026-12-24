//! The branches of a repository, without going through every other reference: libgit2 reads all of `packed-refs` into a table
//! and makes an object of each line, which with thousands of branches is most of a branch list.

use crate::object_id::Format;
use git2::{Oid, ReferenceType, Repository};
use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::Path;

/// A reference's full name and its id, or None for a symbolic one.
type Found = (String, Option<Oid>);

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
/// The answer is libgit2's: what is not as Git writes it, or could be the same name twice, is left to libgit2.
pub(crate) fn branches_below(repo: &Repository, folders: &[&str]) -> Option<Vec<Found>> {
    if let Some(found) = from_files(repo, folders) {
        return Some(found);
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
    Some(found)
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
        let reference = repo.find_reference(&name).ok()?;
        let target = match reference.kind()? {
            ReferenceType::Direct => Some(reference.target()?),
            ReferenceType::Symbolic => None,
        };
        loose.insert(if folds { name.to_lowercase() } else { name.clone() });
        // (a file with zeros is a broken reference, and hides a packed one of its name, as for Git)
        if target.is_some_and(|id| id.is_zero()) {
            continue;
        }
        found.push((name, target));
    }
    let packed = match std::fs::read(common.join("packed-refs")) {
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

/// Adds the names of the files below `folder`, without the locks and what else no reference can be called.
fn walk(folder: &Path, prefix: &str, names: &mut Vec<String>) -> Option<()> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Some(()),
        Err(_) => return None,
    };
    for entry in entries {
        let entry = entry.ok()?;
        let name = format!("{prefix}{}", entry.file_name().to_str()?);
        let kind = entry.file_type().ok()?;
        if kind.is_dir() {
            walk(&entry.path(), &format!("{name}/"), names)?;
        } else if !kind.is_file() {
            return None;
        } else if is_a_name(&name) {
            names.push(name); // (a lock is none; and a file's name is always a safe one)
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
