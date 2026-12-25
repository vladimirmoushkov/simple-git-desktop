//! Names in one tree that a disk takes for one: `C.TXT` and `c.txt` where capitals do not count, and on macOS also a
//! letter with its accent in one piece and in two. libgit2's index keeps one entry for such names (under
//! `core.ignorecase`), so what its checkout leaves has the others as staged deletions, and the next commit deletes them
//! for everybody. Git keeps every entry. A tree with such names is therefore never written by libgit2's checkout.

use crate::config_value::{Choose, flag};
use crate::native_write::worktree_writer::fold_name;
use anyhow::Result;
use git2::Repository;
use std::collections::{HashMap, HashSet};

/// A name with every accent in one piece. macOS takes both spellings for one name.
pub(crate) fn composed(name: &str) -> std::borrow::Cow<'_, str> {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(name)
}

/// Whether the disk can have a file under another spelling of its accents than the one it is asked for. Elsewhere than on macOS
/// nothing here asks for one.
pub(crate) fn both_spellings() -> bool {
    #[cfg(test)]
    if AS_A_MAC.get() {
        return true;
    }
    cfg!(target_os = "macos")
}

/// Whether names that are read from a folder count with every accent in one piece: `core.precomposeunicode`, which only macOS
/// has a use for. `git init` and `git clone` set it there; where it is not set, names count as they are.
pub(crate) fn composes(config: &git2::Config) -> bool {
    both_spellings() && crate::native::config_bool(config, "core.precomposeunicode") == Some(true)
}

#[cfg(test)]
thread_local! {
    /// As on macOS: a folder lists the names of files (with a dot in them) with their accents in pieces, while the disk finds
    /// them under both spellings (they are written in one piece).
    pub(crate) static AS_A_MAC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    /// As on Windows: a folder lists its files (names with a dot) with small letters, while the disk finds them with capitals
    /// (they are written so).
    pub(crate) static AS_WINDOWS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether this disk keeps `\u{e9}` and its other spellings as files of their own. The tests with a made-up disk need that; a disk
/// of a Mac has tests of its own (`tests/native_other_spelling.rs`, `tests/native_new_is_tracked.rs`).
#[cfg(all(test, unix))]
pub(crate) fn has_a_made_up_disk() -> bool {
    let folder = std::env::temp_dir().join(format!("sgd-spellings-{}", crate::revisions::unique_name()));
    std::fs::create_dir_all(folder.join("\u{e9}")).unwrap();
    let is_another = |name: &str| std::fs::symlink_metadata(folder.join(name)).is_err();
    let all = is_another("e\u{301}") && is_another("\u{c9}");
    std::fs::remove_dir_all(&folder).unwrap();
    if !all {
        eprintln!("not run: this disk takes the spellings of a name for one");
    }
    all
}

/// How the name of an entry of `folder` counts. With `composes` its accents are put together, but only where the disk finds the
/// same file under that name: so the name also opens the file, and two files of a disk that tells the spellings apart stay two.
pub(crate) fn listed<'a>(folder: &std::path::Path, name: &'a str, composes: bool) -> std::borrow::Cow<'a, str> {
    #[cfg(test)]
    if AS_WINDOWS.get() && name.contains('.') {
        let small = name.to_lowercase();
        // (a second link to the file, so that it can be read under the listed name, is not listed: nobody shows a `.git`)
        let is_twin = small != name && same_file(&folder.join(name), &folder.join(&small));
        return if is_twin { ".git".into() } else { small.into() };
    }
    if name.is_ascii() || !both_spellings() {
        return name.into();
    }
    let whole = composed(name);
    if composes && (whole == name || same_file(&folder.join(name), &folder.join(&*whole))) {
        return whole;
    }
    #[cfg(test)]
    if AS_A_MAC.get() && name.contains('.') {
        let pieces = icu_normalizer::DecomposingNormalizerBorrowed::new_nfd().normalize(name);
        // (no disk lists one name twice: where another file has it, this disk tells the spellings apart)
        let is_taken =
            folder.join(&*pieces).symlink_metadata().is_ok() && !same_file(&folder.join(name), &folder.join(&*pieces));
        return if is_taken { name.into() } else { pieces };
    }
    name.into()
}

/// Whether one of the files `new`, none of them in the index, is a tracked file under another name: whoever deletes or
/// replaces new files asks this first. Which names are one is the disk's to say: a tracked name that its folder does not list,
/// and that the disk finds all the same, is the file with the same identity. An error names a file about which the disk does
/// not answer.
pub(crate) fn tracked_otherwise(
    repo: &Repository,
    workdir: &std::path::Path,
    new: &[&str],
    index: &git2::Index,
) -> std::result::Result<Option<(String, String)>, String> {
    use crate::native_write::lock_owner::file_identity;
    use crate::not_there::is_absent;
    let config = repo.config().map_err(|error| error.message().to_string())?;
    // (a disk on which `git init` found capitals to count, and no other spelling is known of, lists every name it finds)
    let may_be =
        cfg!(windows) || both_spellings() || crate::native::config_bool(&config, "core.ignorecase") == Some(true);
    if new.is_empty() || !may_be {
        return Ok(None);
    }
    let composes = composes(&config);
    let mut folders: HashMap<String, HashSet<String>> = HashMap::new();
    let mut is_listed = |folder: &str, name: &str| -> std::result::Result<bool, String> {
        if !folders.contains_key(folder) {
            let at = workdir.join(folder);
            let mut names = HashSet::new();
            match std::fs::read_dir(&at) {
                Ok(entries) => {
                    for entry in entries {
                        let name = entry.map_err(|_| folder.to_string())?.file_name();
                        // (a name that is not text is none that is asked for)
                        if let Some(name) = name.to_str() {
                            names.insert(listed(&at, name, composes).into_owned());
                        }
                    }
                }
                Err(error) if is_absent(&error) => {}
                Err(_) => return Err(folder.to_string()),
            }
            folders.insert(folder.to_string(), names);
        }
        Ok(folders[folder].contains(name))
    };
    let mut hidden: Vec<String> = Vec::new();
    for entry in index.iter() {
        let Ok(path) = String::from_utf8(entry.path) else { continue };
        let mut all_listed = true;
        for end in path.match_indices('/').map(|(at, _)| at).chain([path.len()]) {
            let (folder, name) = path[..end].rsplit_once('/').unwrap_or(("", &path[..end]));
            all_listed = is_listed(folder, name)?;
            if !all_listed {
                break;
            }
        }
        if !all_listed {
            match std::fs::symlink_metadata(workdir.join(&path)) {
                Ok(found) if !found.is_dir() => hidden.push(path),
                Err(error) if !is_absent(&error) => return Err(path),
                _ => {}
            }
        }
    }
    if hidden.is_empty() {
        return Ok(None);
    }
    let identity = |path: &str| file_identity(&workdir.join(path)).ok_or_else(|| path.to_string());
    let mut files = HashMap::new();
    for path in new {
        files.insert(identity(path)?, *path);
    }
    for known in hidden {
        if let Some(path) = files.get(&identity(&known)?) {
            return Ok(Some((path.to_string(), known)));
        }
    }
    Ok(None)
}

#[cfg(unix)]
pub(crate) fn same_file(one: &std::path::Path, other: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let place = |path| std::fs::symlink_metadata(path).ok().map(|found| (found.dev(), found.ino()));
    #[cfg(test)]
    if AS_A_MAC.get() && place(other).is_none() {
        // (a name that this disk really has in pieces: a disk of a Mac finds it under the other spelling too)
        let name = |path: &std::path::Path| {
            path.file_name().and_then(|name| name.to_str().map(|name| composed(name).into_owned()))
        };
        return place(one).is_some() && one.parent() == other.parent() && name(one) == name(other);
    }
    place(one).is_some_and(|found| place(other) == Some(found))
}

#[cfg(not(unix))]
pub(crate) fn same_file(_: &std::path::Path, _: &std::path::Path) -> bool {
    false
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

    #[cfg(unix)]
    #[test]
    fn a_disk_that_does_not_answer_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let folder = std::env::temp_dir().join(format!("simplegit-samenames-{}", crate::revisions::unique_name()));
        let repo = Repository::init(&folder).unwrap();
        repo.config().unwrap().set_bool("core.ignorecase", true).unwrap();
        std::fs::create_dir(folder.join("d")).unwrap();
        for name in ["d/a.txt", "new.txt"] {
            std::fs::write(folder.join(name), "x").unwrap();
        }
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("d/a.txt")).unwrap();
        let ask = |new: &[&str]| tracked_otherwise(&repo, &folder, new, &index);
        assert_eq!(ask(&["new.txt"]), Ok(None));
        let allow = |mode| std::fs::set_permissions(folder.join("d"), std::fs::Permissions::from_mode(mode)).unwrap();
        allow(0o300);
        // (whoever may read everything gets an answer)
        let is_closed = std::fs::read_dir(folder.join("d")).is_err();
        let answer = ask(&["new.txt"]);
        allow(0o700);
        assert_eq!(answer, if is_closed { Err("d".to_string()) } else { Ok(None) });
        assert_eq!(ask(&[]), Ok(None));
        let _ = std::fs::remove_dir_all(&folder);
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
