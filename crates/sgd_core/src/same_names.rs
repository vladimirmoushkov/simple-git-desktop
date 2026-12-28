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

/// Whether the disk can have a file under another spelling than the one it is asked for, which Git does not take for the
/// same: on macOS an accent in one piece or in two, there and on Windows the capital of a letter beyond ASCII. Elsewhere
/// nothing here asks for one.
pub(crate) fn both_spellings() -> bool {
    #[cfg(test)]
    if AS_WINDOWS.get() {
        return true;
    }
    cfg!(windows) || both_accents()
}

/// The accents alone.
pub(crate) fn both_accents() -> bool {
    #[cfg(test)]
    if AS_A_MAC.get() {
        return true;
    }
    cfg!(target_os = "macos")
}

/// The tracked paths that can be one of `paths`, or below it, under another spelling: a report of the disk has the disk's
/// own. Which letters are one to it only the disk knows, so every letter beyond ASCII is taken for every other: a path
/// too many is only looked at.
pub(crate) fn tracked_alike<'a>(paths: &[String], tracked: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let alike = |path: &str| -> String {
        let whole = if both_accents() { composed(path) } else { path.into() };
        whole.chars().map(|letter| if letter.is_ascii() { letter.to_ascii_lowercase() } else { '\u{fffd}' }).collect()
    };
    let wanted: HashSet<String> = match both_spellings() {
        true => paths.iter().filter(|path| !path.is_ascii()).map(|path| alike(path)).collect(),
        false => HashSet::new(),
    };
    if wanted.is_empty() {
        return Vec::new();
    }
    let is_wanted = |path: &&str| {
        let path = alike(path);
        wanted.contains(&path) || path.match_indices('/').any(|(at, _)| wanted.contains(&path[..at]))
    };
    tracked.filter(|path| !path.is_ascii()).filter(is_wanted).collect()
}

/// Whether names that are read from a folder count with every accent in one piece: `core.precomposeunicode`, which only macOS
/// has a use for. `git init` and `git clone` set it there; where it is not set, names count as they are.
pub(crate) fn composes(config: &git2::Config) -> bool {
    puts_together(crate::native::config_bool(config, "core.precomposeunicode"), both_accents())
}

fn puts_together(setting: Option<bool>, is_a_mac: bool) -> bool {
    is_a_mac && setting == Some(true)
}

/// A name that a person typed or pasted, of a branch, a remote or a path, as it counts: with `composes` in one piece, as Git
/// takes it (`tests/native_typed_names.rs`). It stays as it is where `is_stored` has exactly this name: then it was read, not
/// typed, and means what it was read from. For a name that is to be made, nothing is asked: `|_| false`.
pub(crate) fn typed<'a>(name: &'a str, composes: bool, is_stored: impl Fn(&str) -> bool) -> std::borrow::Cow<'a, str> {
    if !composes || name.is_ascii() || is_stored(name) {
        return name.into();
    }
    composed(name)
}

/// Whether there can be a disk that has one file for these two names. Which letters are one to it only the disk knows, but of two
/// names in ASCII none takes more for one than capitals. For a question that is dear.
pub(crate) fn can_be_one_file(one: &str, other: &str) -> bool {
    !one.is_ascii() || !other.is_ascii() || one.eq_ignore_ascii_case(other)
}

/// Whether the disk can have one file for the references `one` and `other`.
pub(crate) fn is_one_file(one: &str, other: &str) -> bool {
    one == other || (both_accents() && !one.is_ascii() && !other.is_ascii() && composed(one) == composed(other))
}

/// The names that come in from the window. Only here is a typed name changed; what lies below takes a name as it is given.
impl crate::Git {
    /// `name` as the repository's setting has it. One that cannot be asked keeps the name: the operation itself then says what
    /// is wrong with the repository.
    fn typed_in<'a>(
        &self,
        location: &crate::RepositoryLocation,
        name: &'a str,
        is_stored: impl Fn(&Repository, &str) -> bool,
    ) -> std::borrow::Cow<'a, str> {
        if name.is_ascii() || !both_accents() || !self.is_native() {
            return name.into();
        }
        let Ok(repo) = crate::network_native::open_repository(self, location) else { return name.into() };
        let composes = repo.config().is_ok_and(|config| composes(&config));
        typed(name, composes, |name| is_stored(&repo, name))
    }

    /// The name of a branch that is to be made.
    pub(crate) fn new_branch_name<'a>(
        &self,
        location: &crate::RepositoryLocation,
        name: &'a str,
    ) -> std::borrow::Cow<'a, str> {
        self.typed_in(location, name, |_, _| false)
    }

    /// The name of a branch that is there.
    pub(crate) fn branch_name<'a>(
        &self,
        location: &crate::RepositoryLocation,
        name: &'a str,
    ) -> std::borrow::Cow<'a, str> {
        self.typed_in(location, name, |repo, name| {
            let full = format!("refs/heads/{name}");
            // (what cannot be read is not changed)
            crate::ref_store::stored_alike(repo.commondir(), &full).map_or(true, |stored| stored.contains(&full))
        })
    }

    /// The name that a remote gets, or has, when it is typed as `name`: what is kept beside the remote, such as its sign-in, has to
    /// be kept under this one.
    pub fn remote_name(&self, location: &crate::RepositoryLocation, name: &str, is_new: bool) -> String {
        let is_stored = |repo: &Repository, name: &str| {
            !is_new && repo.remotes().map_or(true, |remotes| remotes.iter().flatten().any(|remote| remote == name))
        };
        self.typed_in(location, name, is_stored).into_owned()
    }

    /// The folder of a worktree that is to be made or moved.
    pub(crate) fn new_folder(
        &self,
        location: &crate::RepositoryLocation,
        folder: std::path::PathBuf,
    ) -> std::path::PathBuf {
        let Some(text) = folder.to_str() else { return folder };
        let whole = self.typed_in(location, text, |_, _| false);
        if whole == text || !is_another_file(&folder, std::path::Path::new(&*whole)) {
            return whole.into_owned().into();
        }
        folder
    }
}

/// Whether both are there, as two files.
pub(crate) fn is_another_file(one: &std::path::Path, other: &std::path::Path) -> bool {
    let is_there = |path: &std::path::Path| std::fs::symlink_metadata(path).is_ok();
    is_there(one) && is_there(other) && !same_file(one, other)
}

/// A path that somebody names, as it counts: with `core.precomposeunicode` in one piece, as Git takes it. It stays as it is
/// where `is_known` has it so (the row of a file that is tracked in pieces), and where this disk has two files.
pub(crate) fn named(
    workdir: &std::path::Path,
    path: String,
    composes: bool,
    is_known: impl Fn(&str) -> bool,
) -> String {
    let whole = typed(&path, composes, is_known).into_owned();
    if whole == path || is_another_file(&workdir.join(&path), &workdir.join(&whole)) { path } else { whole }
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
    if name.is_ascii() || !both_accents() {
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

/// Which of the files `new`, none of them in the index, are a tracked file under another name, each with that name.
/// Whoever deletes or replaces new files asks this first, once for all of them: the answer goes through the whole index.
/// Which names are one is the disk's to say: a tracked name that its folder does not list, and that the disk finds all
/// the same, is the file with the same identity. An error names a file about which the disk does not answer.
pub(crate) fn tracked_otherwise(
    repo: &Repository,
    workdir: &std::path::Path,
    new: &[&str],
    index: &git2::Index,
) -> std::result::Result<Vec<(String, String)>, String> {
    use crate::native_write::lock_owner::file_identity;
    use crate::not_there::is_absent;
    let config = repo.config().map_err(|error| crate::config_value::said(&error))?;
    // (a disk on which `git init` found capitals to count, and no other spelling is known of, lists every name it finds)
    let may_be = both_spellings() || crate::native::config_bool(&config, "core.ignorecase") == Some(true);
    if new.is_empty() || !may_be {
        return Ok(Vec::new());
    }
    let composes = composes(&config);
    // A new file has the spelling of the disk. So the first part of a tracked name that is not listed is missing in a
    // folder above a new file, if the two are one: no other folder has to be read.
    let mut folders: HashMap<&str, HashSet<String>> = HashMap::new();
    for folder in new.iter().flat_map(|path| path.match_indices('/').map(|(at, _)| &path[..at]).chain([""])) {
        if folders.contains_key(folder) {
            continue;
        }
        let at = workdir.join(folder);
        let mut names = HashSet::new();
        for entry in std::fs::read_dir(&at).map_err(|_| folder.to_string())? {
            // (a name that is not text is none that is asked for)
            if let Some(name) = entry.map_err(|_| folder.to_string())?.file_name().to_str() {
                names.insert(listed(&at, name, composes).into_owned());
            }
        }
        folders.insert(folder, names);
    }
    let mut hidden: Vec<String> = Vec::new();
    // (the index is sorted: what follows below a folder that is none of these needs no look)
    let mut elsewhere = String::new();
    for entry in index.iter() {
        let Ok(path) = String::from_utf8(entry.path) else { continue };
        if !elsewhere.is_empty() && path.starts_with(&elsewhere) {
            continue;
        }
        let mut folder = "";
        let mut is_listed = true;
        for end in path.match_indices('/').map(|(at, _)| at).chain([path.len()]) {
            let Some(names) = folders.get(folder) else {
                elsewhere = format!("{folder}/");
                break;
            };
            let name = if folder.is_empty() { &path[..end] } else { &path[folder.len() + 1..end] };
            is_listed = names.contains(name);
            if !is_listed {
                break;
            }
            folder = &path[..end];
        }
        if !is_listed {
            match std::fs::symlink_metadata(workdir.join(&path)) {
                Ok(found) if !found.is_dir() => hidden.push(path),
                Err(error) if !is_absent(&error) => return Err(path),
                _ => {}
            }
        }
    }
    if hidden.is_empty() {
        return Ok(Vec::new());
    }
    let identity = |path: &str| file_identity(&workdir.join(path)).ok_or_else(|| path.to_string());
    let mut files = HashMap::new();
    for path in new {
        files.insert(identity(path)?, *path);
    }
    let mut found = Vec::new();
    for known in hidden {
        if let Some(path) = files.get(&identity(&known)?) {
            found.push((path.to_string(), known));
        }
    }
    Ok(found)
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
pub(crate) fn same_file(one: &std::path::Path, other: &std::path::Path) -> bool {
    use crate::native_write::lock_owner::file_identity;
    file_identity(one).is_some_and(|found| file_identity(other) == Some(found))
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
    fn a_typed_name_is_put_together_on_a_mac_with_the_setting_on_only() {
        let (pieces, whole) = ("the\u{65}\u{301}me/x", "the\u{e9}me/x");
        for is_a_mac in [true, false] {
            for setting in [Some(true), Some(false), None] {
                let composes = puts_together(setting, is_a_mac);
                assert_eq!(composes, is_a_mac && setting == Some(true));
                let expected = if composes { whole } else { pieces };
                assert_eq!(typed(pieces, composes, |_| false), expected, "{is_a_mac} {setting:?}");
                // one that was read stays, and so does one in one piece
                assert_eq!(typed(pieces, composes, |name| name == pieces), pieces);
                assert_eq!(typed(whole, composes, |_| false), whole);
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_disk_that_does_not_answer_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let folder = std::env::temp_dir().join(format!("simplegit-samenames-{}", crate::revisions::unique_name()));
        let repo = Repository::init(&folder).unwrap();
        repo.config().unwrap().set_bool("core.ignorecase", true).unwrap();
        std::fs::create_dir(folder.join("d")).unwrap();
        for name in ["d/a.txt", "d/new.txt", "new.txt"] {
            std::fs::write(folder.join(name), "x").unwrap();
        }
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("d/a.txt")).unwrap();
        let ask = |new: &[&str]| tracked_otherwise(&repo, &folder, new, &index);
        assert_eq!(ask(&["new.txt"]), Ok(Vec::new()));
        let allow = |mode| std::fs::set_permissions(folder.join("d"), std::fs::Permissions::from_mode(mode)).unwrap();
        allow(0o300);
        // (whoever may read everything gets an answer)
        let is_closed = std::fs::read_dir(folder.join("d")).is_err();
        let answer = ask(&["new.txt", "d/new.txt"]);
        allow(0o700);
        assert_eq!(answer, if is_closed { Err("d".to_string()) } else { Ok(Vec::new()) });
        assert_eq!(ask(&[]), Ok(Vec::new()));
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
