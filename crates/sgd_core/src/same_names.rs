//! Names in one tree that a disk takes for one: `C.TXT` and `c.txt` where capitals do not count, and on macOS also a
//! letter with its accent in one piece and in two. libgit2's index keeps one entry for such names (under
//! `core.ignorecase`), so what its checkout leaves has the others as staged deletions, and the next commit deletes them
//! for everybody. Git keeps every entry. A tree with such names is therefore never written by libgit2's checkout.

use crate::config_value::{Choose, flag};
use crate::native_write::worktree_writer::fold_name;
use anyhow::Result;
use git2::Repository;
use std::collections::HashSet;

/// A name with every accent in one piece. macOS takes both spellings for one name.
pub(crate) fn composed(name: &str) -> std::borrow::Cow<'_, str> {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(name)
}

/// The first two names in `tree` that the disk of `repo` takes for one, as Git asks it: `core.ignorecase`, and on macOS
/// `core.precomposeunicode`. Two paths are one only where two entries of the same folder are, so each folder is looked at
/// by itself, and a folder that is there more than once only one time.
pub(crate) fn one_on_disk(
    repo: &Repository,
    tree: &git2::Tree<'_>,
    operation: &str,
) -> Result<Option<(String, String)>> {
    let config = repo.config().map_err(|error| crate::native_write::fatal(&error))?;
    let capitals = flag(&config, "core.ignorecase").unsupported(operation)?.unwrap_or(false);
    let accents =
        cfg!(target_os = "macos") && flag(&config, "core.precomposeunicode").unsupported(operation)?.unwrap_or(false);
    if !capitals && !accents {
        return Ok(None);
    }
    first_pair(repo, tree, &|name| match std::str::from_utf8(name) {
        Ok(name) if capitals => fold_name(name).into_bytes(),
        Ok(name) => composed(name).into_owned().into_bytes(),
        Err(_) if capitals => name.to_ascii_lowercase(),
        Err(_) => name.to_vec(),
    })
}

fn first_pair(
    repo: &Repository,
    tree: &git2::Tree<'_>,
    key: &dyn Fn(&[u8]) -> Vec<u8>,
) -> Result<Option<(String, String)>> {
    let mut folders = vec![(Vec::new(), tree.id())];
    let mut looked_at = HashSet::from([tree.id()]);
    let mut keys = HashSet::new();
    while let Some((folder, id)) = folders.pop() {
        let tree = repo.find_tree(id).map_err(|error| crate::native_write::fatal(&error))?;
        keys.clear();
        for entry in tree.iter() {
            let own = key(entry.name_bytes());
            if keys.contains(&own) {
                let other = tree.iter().find(|other| key(other.name_bytes()) == own).expect("its key is there");
                let shown = |name: &[u8]| String::from_utf8_lossy(&[folder.as_slice(), name].concat()).into_owned();
                return Ok(Some((shown(other.name_bytes()), shown(entry.name_bytes()))));
            }
            keys.insert(own);
            if entry.kind() == Some(git2::ObjectType::Tree) && looked_at.insert(entry.id()) {
                folders.push(([folder.as_slice(), entry.name_bytes(), b"/"].concat(), entry.id()));
            }
        }
    }
    Ok(None)
}

/// The refusal where the engine's own writer cannot write such a tree either, because of `name`.
pub(crate) fn refused(operation: &str, (one, other): &(String, String), name: &str) -> anyhow::Error {
    crate::process::unsupported_error(
        operation,
        format!(
            "'{one}' and '{other}' are the same name on this disk, and the engine cannot write such a tree when it also has \
             the name '{name}'; no file was written"
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_accent_in_pieces_is_put_together() {
        assert_eq!(composed("e\u{301}.txt"), "\u{e9}.txt");
        assert_eq!(composed("\u{e9}.txt"), "\u{e9}.txt");
        assert_ne!(composed("\u{c9}"), composed("e\u{301}"));
    }

    #[test]
    fn a_pair_is_found_in_every_folder() {
        let folder = std::env::temp_dir().join(format!("simplegit-samenames-{}", crate::revisions::unique_name()));
        let repo = Repository::init(&folder).unwrap();
        let blob = repo.blob(b"x").unwrap();
        let tree = |entries: &[(&[u8], git2::Oid, i32)]| {
            let mut builder = repo.treebuilder(None).unwrap();
            for (name, id, mode) in entries {
                builder.insert(*name, *id, *mode).unwrap();
            }
            builder.write().unwrap()
        };
        let pair = |id: git2::Oid| {
            let key = |name: &[u8]| name.to_ascii_lowercase();
            first_pair(&repo, &repo.find_tree(id).unwrap(), &key).unwrap()
        };
        let shown = |one: &str, other: &str| Some((one.to_string(), other.to_string()));
        const FILE: i32 = 0o100644;
        const FOLDER: i32 = 0o040000;
        let plain = tree(&[(b"a", blob, FILE), (b"b", blob, FILE)]);
        assert_eq!(pair(tree(&[(b"x", plain, FOLDER), (b"y", plain, FOLDER)])), None);
        let two = tree(&[(b"C.TXT", blob, FILE), (b"c.txt", blob, FILE)]);
        assert_eq!(pair(tree(&[(b"x", plain, FOLDER), (b"y", two, FOLDER)])), shown("y/C.TXT", "y/c.txt"));
        // two folders with nothing of one name in them, a file and a folder
        assert_eq!(pair(tree(&[(b"E", plain, FOLDER), (b"e", plain, FOLDER)])), shown("E", "e"));
        assert_eq!(pair(tree(&[(b"A", blob, FILE), (b"a", plain, FOLDER)])), shown("A", "a"));
        drop(repo);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
